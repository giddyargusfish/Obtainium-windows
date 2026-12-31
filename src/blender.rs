//! Official stable Blender release metadata. Package paths are evidence only;
//! assets always point to the ordinary first-party downloads review page.
use crate::{
    Asset, Release, download,
    release_options::{ReleaseOptions, choose_release},
    request,
};
use scraper::{ElementRef, Html, Selector};
use std::{collections::HashSet, num::NonZeroU64};
use url::Url;

pub const DOWNLOADS: &str = "https://www.blender.org/download/";
pub const NOTES: &str = "https://developer.blender.org/docs/release_notes/";
pub const LICENSE: &str = "https://www.blender.org/about/license/";
const ARCHIVE: &str = "https://download.blender.org/release/";
const INVALID: &str = "Blender's official stable release notes and Windows metadata did not agree.";

pub fn source_url(url: &Url) -> bool {
    match url.host_str() {
        Some("www.blender.org" | "blender.org") => matches!(url.path(), "/download" | "/download/"),
        Some("developer.blender.org") => url.path() == "/docs/release_notes/",
        _ => false,
    }
}

fn number(s: &str) -> Option<u16> {
    (!s.is_empty()
        && s.len() <= 5
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s.len() == 1 || !s.starts_with('0')))
    .then(|| s.parse().ok())
    .flatten()
}

fn branch(text: &str) -> bool {
    text.split_once('.')
        .is_some_and(|(a, b)| number(a).is_some() && number(b).is_some())
}

fn html(bytes: &[u8]) -> Option<Html> {
    Some(Html::parse_document(std::str::from_utf8(bytes).ok()?))
}

fn stable_series(page: &[u8]) -> Option<String> {
    let document = html(page)?;
    let rows = Selector::parse("article li").ok()?;
    let emphasis = Selector::parse("em").ok()?;
    let anchors = Selector::parse("a").ok()?;
    let mut found = None;
    for row in document.select(&rows) {
        if !row.select(&emphasis).any(|e| {
            e.text()
                .collect::<String>()
                .starts_with("(current stable release - ")
        }) {
            continue;
        }
        let mut links = row.select(&anchors);
        let link = links.next()?;
        let text = link.text().collect::<String>();
        let series = text.strip_prefix("Blender ")?;
        if !branch(series)
            || link.attr("href") != Some(format!("{series}/").as_str())
            || links.next().is_some()
            || found.is_some()
        {
            return None;
        }
        found = Some(series.to_owned());
    }
    found
}

fn published(text: &str, version: &str) -> Option<String> {
    let (date, description) = text
        .trim()
        .strip_prefix("Released on ")?
        .split_once(", Blender ")?;
    if description.split_ascii_whitespace().next()? != version {
        return None;
    }
    let mut words = date.split_ascii_whitespace();
    let month = match words.next()? {
        "January" => 1,
        "February" => 2,
        "March" => 3,
        "April" => 4,
        "May" => 5,
        "June" => 6,
        "July" => 7,
        "August" => 8,
        "September" => 9,
        "October" => 10,
        "November" => 11,
        "December" => 12,
        _ => return None,
    };
    let ordinal = words.next()?;
    let digit_count = ordinal.bytes().take_while(u8::is_ascii_digit).count();
    let (day, suffix) = ordinal.split_at(digit_count);
    let day = number(day)?;
    let expected = match day {
        11..=13 => "th",
        n if n % 10 == 1 => "st",
        n if n % 10 == 2 => "nd",
        n if n % 10 == 3 => "rd",
        _ => "th",
    };
    let year = number(words.next()?)?;
    let days = match month {
        2 if year.is_multiple_of(400) || year.is_multiple_of(4) && !year.is_multiple_of(100) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (suffix == expected
        && (2000..=2100).contains(&year)
        && (1..=days).contains(&day)
        && words.next().is_none())
    .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

fn released_patch(series: &str, page: &[u8]) -> Option<(String, String)> {
    let document = html(page)?;
    let headings = Selector::parse("article h2").ok()?;
    let mut seen = HashSet::new();
    let mut best = None;
    let prefix = format!("Blender {series}.");
    for heading in document.select(&headings) {
        let title = heading.text().next()?;
        let Some(tail) = title.trim().strip_prefix(&prefix) else {
            continue;
        };
        let Some(patch) = number(tail) else {
            continue;
        };
        let following = heading.next_siblings().find_map(ElementRef::wrap)?;
        let text = following.text().collect::<String>();
        if following.value().name() != "p" || !text.trim_start().starts_with("Released on ") {
            continue;
        }
        let version = format!("{series}.{patch}");
        let date = published(&text, &version)?;
        if !seen.insert(patch) {
            return None;
        }
        if best.as_ref().is_none_or(|(old, _, _)| patch > *old) {
            best = Some((patch, version, date));
        }
    }
    best.map(|(_, version, date)| (version, date))
}

fn exact_size(index: &str, name: &str) -> Option<u64> {
    let marker = format!(r#"<a href="{name}">{name}</a>"#);
    let mut exact = index
        .lines()
        .filter_map(|line| line.trim().strip_prefix(&marker));
    let mut parts = exact.next()?.split_ascii_whitespace();
    parts.next()?; // nginx date
    parts.next()?; // nginx time
    let size = parts.next()?.parse::<NonZeroU64>().ok()?.get();
    (parts.next().is_none() && exact.next().is_none() && size <= download::MAX_BYTES)
        .then_some(size)
}

fn exact_sha(checksum: &str, name: &str) -> Option<[u8; 32]> {
    let mut found = None;
    for line in checksum.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(digest) = fields.next() else {
            continue;
        };
        if fields
            .next()
            .map(|field| field.strip_prefix('*').unwrap_or(field))
            != Some(name)
        {
            continue;
        }
        if found.is_some() || fields.next().is_some() {
            return None;
        }
        found = Some(download::parse_sha256(&format!("sha256:{digest}"))?);
    }
    found
}

fn package_metadata(
    series: &str,
    version: &str,
    index: &[u8],
    checksum: &[u8],
    archives: bool,
) -> Option<Vec<Asset>> {
    let index = std::str::from_utf8(index).ok()?;
    let checksum = std::str::from_utf8(checksum).ok()?;
    if !index.contains(&format!(
        "<title>Index of /release/Blender{series}/</title>"
    )) {
        return None;
    }
    let url = Url::parse(DOWNLOADS).ok()?;
    let mut assets = Vec::new();
    for ext in ["msi", "zip"]
        .into_iter()
        .filter(|ext| *ext != "zip" || archives)
    {
        for arch in ["x64", "arm64"] {
            let name = format!("blender-{version}-windows-{arch}.{ext}");
            if let (Some(size), Some(sha256)) =
                (exact_size(index, &name), exact_sha(checksum, &name))
            {
                assets.push(Asset {
                    name,
                    url: url.clone(),
                    size,
                    sha256: Some(sha256),
                });
            }
        }
    }
    assets
        .iter()
        .any(|a| a.name.ends_with(".msi"))
        .then_some(assets)
}

pub fn decode(
    docs: &[u8],
    patches: &[u8],
    index: &[u8],
    checksum: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    let series = stable_series(docs).ok_or(INVALID)?;
    let (version, published) = released_patch(&series, patches).ok_or(INVALID)?;
    let assets =
        package_metadata(&series, &version, index, checksum, options.include_zip).ok_or(INVALID)?;
    let label = format!("Blender {version}");
    choose_release([(label, Release { tag: version, published, assets,
        notes: "Published corrective release in Blender's current stable series. This profile does not track LTS, experimental builds, nightlies, initial series releases without published corrective notes, or store editions. Review system and graphics requirements on the official site. No installer or mirror will be opened by Obtainium.".into(),
    })], options)
}

pub fn latest(options: &ReleaseOptions) -> Result<Release, String> {
    let docs = request(NOTES, "Blender", "text/html")?;
    let series = stable_series(&docs).ok_or(INVALID)?;
    let patches = request(
        &format!("{NOTES}{series}/corrective_releases/"),
        "Blender corrective releases",
        "text/html",
    )?;
    let (version, _) = released_patch(&series, &patches).ok_or(INVALID)?;
    let base = format!("{ARCHIVE}Blender{series}/");
    let (index, checksum) = std::thread::scope(|scope| {
        let dir = scope.spawn(|| request(&base, "Blender release directory", "text/html"));
        let sha = request(
            &format!("{base}blender-{version}.sha256"),
            "Blender checksums",
            "text/plain",
        );
        (
            dir.join()
                .map_err(|_| "Blender's metadata worker stopped unexpectedly."),
            sha,
        )
    });
    decode(&docs, &patches, &index??, &checksum?, options)
}
