//! Upstream's HTML source as a pure decoder: find links on publisher pages,
//! follow up to ten intermediate links and pick one Windows package. Pages come
//! from a caller-supplied reader. Nothing here opens a connection, downloads a
//! package or decides that its license allows one.
//!
//! Ported from `lib/app_sources/html.dart` at the pinned upstream. Deliberate
//! differences: only HTTPS is followed, the default link filter keeps Windows
//! package names instead of APKs, and without a version rule the pseudo-version
//! is a digest of the link, so a file replaced at the same address goes
//! unnoticed. Direct-file mode takes only an ETag as its pseudo-version.
//! Release dates written without a time zone are read as UTC, and custom date
//! formats cover the English year, month, day, weekday and time fields only.
//! Request headers are not ported.
use crate::{
    Asset, Release, Repo,
    compat::{self, Architecture},
    page,
    release_options::{ReleaseOptions, choose_release, compile_rule},
    safe_windows_name, secure_url,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use url::Url;

pub const MAX_STEPS: usize = 10;
const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINKS: usize = 5_000;

/// How links are found and ordered on one page.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct LinkRules {
    /// Upstream `customLinkFilterRegex`; empty keeps Windows package names.
    pub filter: String,
    pub filter_by_text: bool,
    pub match_outside_anchors: bool,
    pub skip_sort: bool,
    pub reverse_sort: bool,
    pub sort_by_last_segment: bool,
    /// Upstream `autoLinkFilterByArch`, used on intermediate steps only.
    pub by_architecture: bool,
}

/// Stored per source in its release options.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Rules {
    /// The address is itself the package; only the package filter applies.
    pub direct_file: bool,
    /// Each names the page to read next; an empty filter is ignored, as upstream.
    pub steps: Vec<LinkRules>,
    pub links: LinkRules,
    /// Upstream `apkFilterRegEx` and `invertAPKFilter`, applied to the address.
    pub package_filter: String,
    pub invert_package_filter: bool,
    pub version_rule: String,
    /// `$0`, `2` or a template such as `$1.$2`; empty means the whole match.
    pub match_group: String,
    pub version_from_page: bool,
    /// The device's architectures, most preferred first. Not stored: a check
    /// fills it in for the device it runs on.
    #[serde(skip)]
    pub architectures: Vec<Architecture>,
    /// Upstream `releaseDateRegEx`, its match group and its `intl` date format.
    pub date_rule: String,
    pub date_group: String,
    pub date_format: String,
    /// Upstream's "release date as version".
    pub version_is_date: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    /// The version identifies the link and is not a publisher version number.
    pub pseudo: bool,
    pub asset: Asset,
    /// RFC 3339 in UTC, when a date rule found one.
    pub released: Option<String>,
    /// The last page read.
    pub page: Url,
}

/// `read` returns the address that answered, after any redirects, and its body.
pub fn resolve(
    start: &Url,
    rules: &Rules,
    mut read: impl FnMut(&Url) -> Result<(Url, String), String>,
) -> Result<Found, String> {
    let steps: Vec<_> = (rules.steps.iter())
        .filter(|step| !step.filter.is_empty())
        .collect();
    if steps.len() > MAX_STEPS {
        return Err("Too many intermediate links.".into());
    }
    let mut fetch = |url: &Url| {
        if !secure_url(url) {
            return Err("Only plain HTTPS pages are read.".to_owned());
        }
        let (answered, body) = read(url)?;
        if !secure_url(&answered) {
            return Err("The page redirected away from HTTPS.".into());
        }
        if body.len() > MAX_PAGE_BYTES {
            return Err("The publisher page is too large.".into());
        }
        Ok((answered, body))
    };
    let mut next = start.clone();
    for step in steps {
        let (page, body) = fetch(&next)?;
        let mut found = links(&body, &page, step)?;
        if step.by_architecture {
            found = for_architecture(found, &rules.architectures);
        }
        let chosen = found.pop().ok_or("No intermediate link matched.")?;
        next = Url::parse(&chosen.url).map_err(|_| "An intermediate link is not an address.")?;
    }
    let (page, body) = fetch(&next)?;
    let mut found = links(&body, &page, &rules.links)?;
    if let Some(rule) = compile_rule(&rules.package_filter)? {
        found.retain(|link| rule.is_match(&link.url) != rules.invert_package_filter);
    }
    // The last link wins. An unusable winner is an error, never a reason to
    // fall back to an earlier and possibly older one.
    let chosen = found.pop().ok_or("No package link matched on the page.")?;
    let url = Url::parse(&chosen.url).map_err(|_| "The package link is not an address.")?;
    if !secure_url(&url) {
        return Err("The package link is not a plain HTTPS address.".into());
    }
    let name = package_name(&url)?;
    let released = release_date(rules, &body, &page, &chosen.url)?;
    let (version, pseudo) = if rules.version_is_date {
        let date = released.ok_or("The release date rule did not find a date.")?;
        (date.timestamp_micros().to_string(), true)
    } else if let Some(rule) = compile_rule(&rules.version_rule)? {
        let text = if rules.version_from_page {
            joined_lines(&body)
        } else {
            decode(&chosen.url)
        };
        (version(&rule, &rules.match_group, &text)?, false)
    } else {
        let digest = Sha256::digest(chosen.url.as_bytes());
        let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        (hex, true)
    };
    Ok(Found {
        version,
        pseudo,
        asset: Asset {
            name,
            url,
            size: 0,
            sha256: None,
        },
        released: released.map(|date| date.to_rfc3339_opts(SecondsFormat::Secs, true)),
        page,
    })
}

/// Upstream's direct-file mode: the address is the package. `head` returns the
/// address that answered and its ETag, without reading the file.
pub fn resolve_direct(
    start: &Url,
    head: impl FnOnce(&Url) -> Result<(Url, Option<String>), String>,
) -> Result<Found, String> {
    if !secure_url(start) {
        return Err("Only plain HTTPS addresses are read.".into());
    }
    let name = package_name(start)?;
    let (answered, etag) = head(start)?;
    if !secure_url(&answered) {
        return Err("The address redirected away from HTTPS.".into());
    }
    let version = etag
        .map(|tag| tag.trim().to_owned())
        .filter(|tag| !tag.is_empty() && tag.len() <= 200 && !tag.chars().any(char::is_control))
        .ok_or("The server sent no ETag, so changes can't be detected.")?;
    Ok(Found {
        version,
        pseudo: true,
        asset: Asset {
            name,
            url: start.clone(),
            size: 0,
            sha256: None,
        },
        released: None,
        page: answered,
    })
}

fn package_name(url: &Url) -> Result<String, String> {
    url.path_segments()
        .and_then(|mut parts| parts.next_back())
        .map(decode)
        .filter(|name| safe_windows_name(name))
        .ok_or_else(|| "The selected link is not a Windows package.".into())
}

/// Upstream joins lines with a literal backslash and `n`.
fn joined_lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\\n")
}

/// When links differ by architecture, keep the most preferred one, after any
/// that say they are universal. Otherwise change nothing.
fn for_architecture(all: Vec<Link>, preferred: &[Architecture]) -> Vec<Link> {
    let of = |link: &Link| compat::architecture(&decode(&link.url));
    for &wanted in preferred {
        let matching = all.iter().filter(|link| of(link) == Some(wanted)).count();
        if matching == 0 || matching == all.len() {
            continue;
        }
        let universal = all.iter().filter(|link| {
            of(link).is_none() && link.url.to_ascii_lowercase().contains("universal")
        });
        let chosen = all.iter().filter(|link| of(link) == Some(wanted));
        return universal.chain(chosen).cloned().collect();
    }
    all
}

/// The date beside the chosen link when its own block has one, so a page with
/// a date per file does not lend another file's date; else anywhere on the page.
fn release_date(
    rules: &Rules,
    body: &str,
    page: &Url,
    selected: &str,
) -> Result<Option<DateTime<Utc>>, String> {
    let Some(rule) = compile_rule(&rules.date_rule)? else {
        return Ok(None);
    };
    let format = match rules.date_format.trim() {
        "" => None,
        pattern => Some(date_pattern(pattern)?),
    };
    let read = |text: &str| {
        let found = version(&rule, &rules.date_group, text).ok()?;
        parse_date(&found, format.as_deref())
    };
    let html = scraper::Html::parse_document(body);
    let anchors = scraper::Selector::parse("a[href]").expect("static link selector");
    let bare = |url: &str| {
        Url::parse(url).map(|mut url| {
            url.set_fragment(None);
            url
        })
    };
    let target = bare(selected).ok();
    for anchor in html.select(&anchors) {
        let linked = (anchor.value().attr("href"))
            .and_then(|href| page.join(href.trim()).ok())
            .and_then(|url| bare(url.as_str()).ok());
        if linked.is_none() || linked != target {
            continue;
        }
        let blocks =
            std::iter::once(anchor).chain(anchor.ancestors().filter_map(scraper::ElementRef::wrap));
        for block in blocks.take(4) {
            let text: String = block.text().collect();
            if let Some(date) = read(&(joined_lines(text.trim()) + "\\n")) {
                return Ok(Some(date));
            }
        }
    }
    Ok(read(&joined_lines(body)))
}

/// An `intl` `DateFormat` pattern as the parser's own pattern.
fn date_pattern(pattern: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            for literal in chars.by_ref().take_while(|&c| c != '\'') {
                out.push_str(if literal == '%' { "%%" } else { "" });
                if literal != '%' {
                    out.push(literal);
                }
            }
            continue;
        }
        if !c.is_ascii_alphabetic() {
            out.push_str(if c == '%' { "%%" } else { "" });
            if c != '%' {
                out.push(c);
            }
            continue;
        }
        let mut count = 1;
        while chars.next_if_eq(&c).is_some() {
            count += 1;
        }
        out.push_str(match (c, count) {
            ('y', 2) => "%y",
            ('y', _) => "%Y",
            ('M', 1 | 2) => "%m",
            ('M', 3) => "%b",
            ('M', _) => "%B",
            ('d', 1 | 2) => "%d",
            ('E', 1..=3) => "%a",
            ('E', _) => "%A",
            ('H', 1 | 2) => "%H",
            ('h', 1 | 2) => "%I",
            ('m', 1 | 2) => "%M",
            ('s', 1 | 2) => "%S",
            ('a', _) => "%p",
            _ => return Err("This release date format is not supported.".into()),
        });
    }
    Ok(out)
}

fn parse_date(found: &str, format: Option<&str>) -> Option<DateTime<Utc>> {
    // Pages often write `3rd` and `pm`; the parser wants `3` and `PM`.
    let tidy = Regex::new(r"(\d+)(?:st|nd|rd|th|ST|ND|RD|TH)\b").expect("static rule");
    let text = tidy.replace_all(found.trim(), "$1").into_owned();
    let parse = |format: &str| {
        NaiveDateTime::parse_from_str(&text, format)
            .ok()
            .or_else(|| {
                NaiveDate::parse_from_str(&text, format)
                    .ok()?
                    .and_hms_opt(0, 0, 0)
            })
            .map(|date| date.and_utc())
    };
    format.and_then(parse).or_else(|| {
        DateTime::parse_from_rfc3339(&text)
            .ok()
            .map(|date| date.with_timezone(&Utc))
            .or_else(|| {
                [
                    "%Y-%m-%dT%H:%M:%S",
                    "%Y-%m-%d %H:%M:%S",
                    "%Y-%m-%d %H:%M",
                    "%Y-%m-%d",
                ]
                .into_iter()
                .find_map(parse)
            })
    })
}

impl Rules {
    /// Reject rules that could not be run, before they are saved or used.
    pub fn validate(&self) -> Result<(), String> {
        if self.steps.len() > MAX_STEPS {
            return Err("Too many intermediate links.".into());
        }
        for link in self.steps.iter().chain([&self.links]) {
            compile_rule(&link.filter)?;
        }
        for rule in [&self.package_filter, &self.version_rule, &self.date_rule] {
            compile_rule(rule)?;
        }
        let templates = [&self.match_group, &self.date_group, &self.date_format];
        if templates.iter().any(|text| text.len() > 100) {
            return Err("A match group or date format is too long.".into());
        }
        if !self.date_format.trim().is_empty() {
            date_pattern(self.date_format.trim())?;
        }
        if self.version_is_date && self.date_rule.is_empty() {
            return Err("Using the release date as version needs a date rule.".into());
        }
        Ok(())
    }
}

/// What this build runs, best first. An x64 build under emulation on ARM64
/// still prefers x64.
fn build_architectures() -> Vec<Architecture> {
    if cfg!(target_arch = "aarch64") {
        vec![Architecture::Arm64, Architecture::X64, Architecture::X86]
    } else if cfg!(target_arch = "x86_64") {
        vec![Architecture::X64, Architecture::X86]
    } else {
        vec![Architecture::X86]
    }
}

/// A tracked publisher page or direct file under its stored rules, read
/// through `send`.
pub fn release(
    repo: &Repo,
    options: &ReleaseOptions,
    mut send: impl FnMut(&page::Request) -> Result<page::Reply, String>,
) -> Result<Release, String> {
    let start = Url::parse(&repo.release_index()).map_err(|_| "Invalid page address.")?;
    let mut rules = options.page_rules.as_deref().cloned().unwrap_or_default();
    rules.validate()?;
    rules.architectures = build_architectures();
    let found = if rules.direct_file {
        resolve_direct(&start, |url| page::etag(url, &mut send))?
    } else {
        resolve(&start, &rules, |url| page::read(url, &mut send))?
    };
    let notes = if rules.direct_file {
        "The version shown is the server's ETag for this file."
    } else if rules.version_is_date {
        "The version shown is the publisher's release date."
    } else if found.pseudo {
        "The version shown identifies the download link. A file replaced at the same address is not noticed."
    } else {
        ""
    };
    let release = Release {
        tag: found.version,
        published: found.released.unwrap_or_default(),
        assets: vec![found.asset],
        notes: notes.into(),
    };
    choose_release([(release.tag.clone(), release)], options)
}

pub(crate) fn latest(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    release(repo, options, page::send_public)
}

/// The page's candidate links, filtered and in upstream order.
pub fn links(body: &str, page: &Url, rules: &LinkRules) -> Result<Vec<Link>, String> {
    let filter = compile_rule(&rules.filter)?;
    let html = scraper::Html::parse_document(body);
    let anchors = scraper::Selector::parse("a[href]").expect("static link selector");
    let mut all: Vec<Link> = html
        .select(&anchors)
        .filter_map(|a| {
            let href = a.value().attr("href").filter(|href| !href.is_empty())?;
            let text: String = a.text().collect();
            let text = if text.is_empty() {
                leaf(href).to_owned()
            } else {
                text
            };
            let url = page.join(href).ok()?.into();
            Some(Link { url, text })
        })
        .take(MAX_LINKS)
        .collect();
    let no_anchors = all.is_empty();
    if no_anchors || rules.match_outside_anchors {
        let mut more = Vec::new();
        if no_anchors {
            match serde_json::from_str::<serde_json::Value>(body) {
                Ok(json) => {
                    let mut strings = Vec::new();
                    collect(&json, &mut strings);
                    more = in_text(&strings.join("\n"));
                    if more.is_empty() {
                        let joined: Vec<String> = (strings.iter())
                            .filter_map(|text| page.join(text).ok().map(Into::into))
                            .collect();
                        more = in_text(&joined.join("\n"));
                    }
                }
                Err(_) => more = in_text(body),
            }
        }
        if rules.match_outside_anchors {
            more.extend(in_text(body));
            let any = scraper::Selector::parse("*").expect("static selector");
            for element in html.select(&any) {
                for (_, value) in element.value().attrs() {
                    let value = value.trim();
                    let lower = value.to_ascii_lowercase();
                    let absolute = ["http://", "https://", "ftp://"]
                        .iter()
                        .any(|scheme| lower.starts_with(scheme));
                    if (absolute || value.starts_with('/'))
                        && let Ok(url) = page.join(value)
                    {
                        let url = String::from(url);
                        let text = leaf(&url).to_owned();
                        more.push(Link { url, text });
                    }
                }
            }
        }
        for link in more {
            if all.len() < MAX_LINKS && !all.iter().any(|known| known.url == link.url) {
                all.push(link);
            }
        }
    }
    all.retain(|link| {
        let address = decode(&link.url);
        let subject = if rules.filter_by_text {
            &link.text
        } else {
            &address
        };
        match &filter {
            Some(rule) => rule.is_match(subject),
            None => {
                let subject = subject.trim();
                let path = match Url::parse(subject) {
                    Ok(url) => url.path().to_owned(),
                    Err(_) => subject.to_owned(),
                };
                safe_windows_name(&decode(leaf(&path)))
            }
        }
    });
    if !rules.skip_sort {
        all.sort_by(|a, b| {
            if rules.sort_by_last_segment {
                let last = |url: &str| {
                    (url.split('/').rfind(|part| !part.is_empty()))
                        .unwrap_or_default()
                        .to_owned()
                };
                natural(&last(&a.url), &last(&b.url))
            } else {
                natural(&a.url, &b.url)
            }
        });
    }
    if rules.reverse_sort {
        all.reverse();
    }
    Ok(all)
}

fn leaf(address: &str) -> &str {
    address.rsplit('/').next().unwrap_or_default()
}

fn collect(value: &serde_json::Value, into: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) => into.push(text.clone()),
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect(item, into)),
        serde_json::Value::Object(map) => map.values().for_each(|item| collect(item, into)),
        _ => {}
    }
}

/// Addresses written in plain text, without trailing punctuation.
fn in_text(text: &str) -> Vec<Link> {
    let pattern = Regex::new(r#"(?:http|https|ftp)://[^\s"'<>\[\]{}]+"#).expect("static rule");
    pattern
        .find_iter(text)
        .take(MAX_LINKS)
        .map(|found| {
            let mut url = found.as_str();
            loop {
                url = url.trim_end_matches(['.', ',', ';', ':', '!', '?']);
                if url.ends_with(')') && url.matches('(').count() < url.matches(')').count() {
                    url = &url[..url.len() - 1];
                    continue;
                }
                break;
            }
            Link {
                url: url.to_owned(),
                text: leaf(url).to_owned(),
            }
        })
        .collect()
}

/// Percent-decoding that, like Dart's `decodeFull`, leaves reserved characters
/// escaped and returns the input unchanged when the result is not text.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| bytes.get(at + 1..at + 3))
            .flatten()
            .filter(|pair| pair.iter().all(u8::is_ascii_hexdigit))
            .and_then(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .filter(|byte| !b";/?:@&=+$,#".contains(byte));
        match escaped {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// Upstream `compareAlphaNumeric`: digit runs compare as numbers and sort after
/// other text.
fn natural(a: &str, b: &str) -> Ordering {
    fn runs(text: &str) -> Vec<&str> {
        let mut found = Vec::new();
        let mut start = 0;
        let mut digit = None;
        for (at, c) in text.char_indices() {
            if digit.is_some_and(|previous| previous != c.is_ascii_digit()) {
                found.push(&text[start..at]);
                start = at;
            }
            digit = Some(c.is_ascii_digit());
        }
        if !text.is_empty() {
            found.push(&text[start..]);
        }
        found
    }
    let (a, b) = (runs(a), runs(b));
    for (x, y) in a.iter().zip(&b) {
        let number = |run: &str| run.starts_with(|c: char| c.is_ascii_digit());
        let order = match (number(x), number(y)) {
            (true, true) => match (x.parse::<i64>(), y.parse::<i64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                _ => x.cmp(y),
            },
            (false, false) => x.cmp(y),
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    a.len().cmp(&b.len())
}

/// The last match of the rule, rendered through the group template.
fn version(rule: &Regex, group: &str, text: &str) -> Result<String, String> {
    let none = || "The version rule did not match.".to_owned();
    let found = rule.captures_iter(text).last().ok_or_else(none)?;
    let group = group.trim();
    let template = match group {
        "" => "$0".to_owned(),
        g if g.bytes().all(|b| b.is_ascii_digit()) => format!("${g}"),
        g => g.to_owned(),
    };
    let reference = Regex::new(r"\\?\$[0-9]+").expect("static rule");
    if !reference.is_match(&template) {
        return Err(none());
    }
    let mut missing = false;
    let out = reference.replace_all(&template, |hit: &regex::Captures| {
        let hit = &hit[0];
        if let Some(literal) = hit.strip_prefix('\\') {
            return literal.to_owned();
        }
        match hit[1..].parse::<usize>() {
            Ok(n) if n < found.len() => {
                found.get(n).map_or_else(String::new, |m| m.as_str().into())
            }
            _ => {
                missing = true;
                String::new()
            }
        }
    });
    let out = out.into_owned();
    if missing || out.is_empty() || out.len() > 200 || out.chars().any(char::is_control) {
        return Err(none());
    }
    Ok(out)
}
