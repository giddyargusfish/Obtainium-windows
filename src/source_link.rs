//! Source-only Obtainium add envelope. A successful result is local review
//! input, never configuration import, installation, networking, or consent.
#[cfg(feature = "qa-fixtures")]
pub mod backup_review;
#[cfg(feature = "qa-fixtures")]
pub mod config_review;

use crate::{Forge, Repo};
use std::fmt;
use url::Url;

const LIMIT: usize = 3072;
const SHARES: &str = "apps.obtainium.imranr.dev";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    UnsupportedAction,
    UnsupportedSource,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Invalid => "The Obtainium link is incomplete or ambiguous. Use one exact source URL.",
            Self::UnsupportedAction => "This Obtainium link cannot be applied on Windows. Only single-source Add links are supported here.",
            Self::UnsupportedSource => "This Add link does not identify a supported public publisher source. Enter the publisher's source URL separately.",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    repo: Repo,
    canonical: String,
}
impl Preview {
    pub fn repo(&self) -> &Repo {
        &self.repo
    }
    pub fn canonical(&self) -> &str {
        &self.canonical
    }
}

fn plain(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= LIMIT
        && value
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && b != b'\\')
}

fn hex(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).map(|d| d as u8)
}

fn percent_once(raw: &str) -> Result<String, Error> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut ascii = raw.bytes();
    while let Some(byte) = ascii.next() {
        let out = if byte == b'%' {
            let high = ascii.next().and_then(hex).ok_or(Error::Invalid)?;
            let low = ascii.next().and_then(hex).ok_or(Error::Invalid)?;
            (high << 4) | low
        } else {
            byte
        };
        bytes.push(out);
    }
    String::from_utf8(bytes).map_err(|_| Error::Invalid)
}

fn query(raw: &str, key: &str) -> Result<String, Error> {
    let (name, value) = raw.split_once('=').ok_or(Error::Invalid)?;
    // A literal '+', second argument or fragment is ambiguous in this slot.
    if name != key || value.is_empty() || value.contains(['&', '+', '#', '?', '=']) {
        return Err(Error::Invalid);
    }
    percent_once(value)
}

fn classify(raw: &str) -> Option<(&str, &str)> {
    raw.split_once("://")
}

/// Distinguish a recognized envelope from an ordinary source URL. Returning
/// None is only for unrelated input and preserves the normal Add workflow.
pub fn review(raw: &str) -> Option<Result<Preview, Error>> {
    let raw = raw.trim_matches(' ');
    let (scheme, rest) = classify(raw)?;
    if scheme.eq_ignore_ascii_case("obtainium") {
        return Some(add(rest));
    }
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let prefix = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !prefix.eq_ignore_ascii_case(SHARES) {
        return None;
    }
    Some((|| {
        if !plain(raw) || raw.contains('#') {
            return Err(Error::Invalid);
        }
        let path = rest.get(prefix.len()..).ok_or(Error::Invalid)?;
        let wrapped = query(
            path.strip_prefix("/redirect?")
                .ok_or(Error::UnsupportedAction)?,
            "r",
        )?;
        let (scheme, rest) = classify(&wrapped).ok_or(Error::Invalid)?;
        if !scheme.eq_ignore_ascii_case("obtainium") {
            return Err(Error::UnsupportedAction);
        }
        add(rest)
    })())
}

fn add(rest: &str) -> Result<Preview, Error> {
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    if !host.eq_ignore_ascii_case("add") {
        return Err(Error::UnsupportedAction);
    }
    if !plain(rest) || rest.contains('#') {
        return Err(Error::Invalid);
    }
    let value = if let Some(raw) = tail.strip_prefix('?').or_else(|| tail.strip_prefix("/?")) {
        query(raw, "url")?
    } else if let Some(raw) = tail.strip_prefix('/') {
        if raw.is_empty() || raw.contains('?') {
            return Err(Error::Invalid);
        }
        // An upstream Android share may embed the literal URL, preserving
        // its inner encoded path. Otherwise decode one envelope path layer.
        if raw
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            raw.into()
        } else {
            percent_once(raw)?
        }
    } else {
        return Err(Error::Invalid);
    };
    publisher_source(&value)
}

fn exact_outer_parts(raw: &str) -> Result<(Url, Vec<&str>), Error> {
    if !plain(raw) || raw.contains(['?', '#']) {
        return Err(Error::Invalid);
    }
    let (scheme, rest) = classify(raw).ok_or(Error::UnsupportedSource)?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(Error::UnsupportedSource);
    }
    let (authority, path) = rest.split_once('/').ok_or(Error::UnsupportedSource)?;
    let url = Url::parse(raw).map_err(|_| Error::Invalid)?;
    if !crate::secure_url(&url)
        || !url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(authority))
    {
        return Err(Error::UnsupportedSource);
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let parts: Vec<_> = if path.is_empty() {
        Vec::new()
    } else {
        path.split('/').collect()
    };
    if parts.iter().any(|segment| {
        percent_once(segment).map_or(true, |s| {
            s.is_empty()
                || matches!(s.as_str(), "." | "..")
                || s.contains(['/', '\\', '%', '?', '#'])
                || s.chars().any(char::is_control)
        })
    }) {
        return Err(Error::Invalid);
    }
    Ok((url, parts))
}

fn publisher_source(raw: &str) -> Result<Preview, Error> {
    let (url, path) = exact_outer_parts(raw)?;
    let repo = Repo::parse(url.as_str()).map_err(|_| Error::UnsupportedSource)?;
    let supported = match repo.forge() {
        Forge::GitHub | Forge::Codeberg => matches!(path.as_slice(), [_, _] | [_, _, "releases"]),
        Forge::GitLab => match path.iter().position(|part| *part == "-") {
            Some(position) => {
                position >= 2 && path.len() == position + 2 && path.last() == Some(&"releases")
            }
            None => path.len() >= 2,
        },
        Forge::SourceHut => matches!(path.as_slice(), [_, _] | [_, _, "refs"]),
        Forge::SourceForge => !path.iter().skip(3).any(|part| {
            let part = percent_once(part).unwrap_or_default().to_ascii_lowercase();
            part == "download"
                || [
                    ".exe",
                    ".msi",
                    ".msix",
                    ".msixbundle",
                    ".appx",
                    ".zip",
                    ".7z",
                    ".apk",
                ]
                .iter()
                .any(|suffix| part.ends_with(suffix))
        }),
        Forge::Gimp | Forge::Vlc | Forge::Krita | Forge::Blender => true,
        Forge::Itch => path.len() == 1,
        Forge::Appcast | Forge::Jenkins | Forge::Html | Forge::SelfGitLab | Forge::Forgejo => false,
    };
    if !supported {
        return Err(Error::UnsupportedSource);
    }
    let canonical = repo.release_index();
    if Repo::parse(&canonical).ok().as_ref() != Some(&repo) {
        return Err(Error::UnsupportedSource);
    }
    Ok(Preview { repo, canonical })
}

/// The outgoing plain URL is subject to the same exact-identity rules as
/// an incoming Add link. This checks shape, not public visibility or license.
pub fn shareable_url(repo: &Repo) -> Option<String> {
    if matches!(
        repo.forge(),
        Forge::Jenkins | Forge::Appcast | Forge::Html | Forge::SelfGitLab | Forge::Forgejo
    ) {
        return None;
    }
    let canonical = repo.release_index();
    let preview = publisher_source(&canonical).ok()?;
    (preview.repo() == repo).then_some(canonical)
}

/// Used by explicit startup review only. Even an invalid explicit request
/// suppresses ordinary check-on-open, so a link is not a trigger to fetch.
pub fn startup(value: Option<&str>) -> Result<Preview, Error> {
    value.and_then(review).unwrap_or(Err(Error::Invalid))
}
