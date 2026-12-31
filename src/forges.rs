//! Public GitLab and Codeberg release adapters. Explicit publisher links are
//! visible, but unverified installer bytes never enter the GitHub handoff.
use crate::release_options::{ReleaseOptions, choose_release};
use crate::{Asset, Forge, Release, Repo, request_json, safe_windows_name, secure_url};
use serde::Deserialize;
use std::collections::HashSet;
use url::Url;

#[derive(Deserialize)]
struct GitLabLinks {
    #[serde(default)]
    links: Vec<GitLabLink>,
}
#[derive(Deserialize)]
struct GitLabLink {
    name: String,
    direct_asset_url: Option<String>,
    url: Option<String>,
}
#[derive(Deserialize)]
struct GitLabRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    released_at: String,
    description: Option<String>,
    #[serde(default)]
    upcoming_release: bool,
    assets: Option<GitLabLinks>,
}
#[derive(Deserialize)]
struct CodebergAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}
#[derive(Deserialize)]
struct CodebergRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    published_at: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<CodebergAsset>,
}

pub fn clean_notes(text: &str) -> String {
    text.chars()
        .filter(|c| {
            (!c.is_control() || matches!(c, '\n' | '\r' | '\t'))
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(16000)
        .collect()
}

pub(crate) fn valid_tag(tag: &str) -> bool {
    !tag.trim().is_empty()
        && tag.len() <= 255
        && !tag.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}
pub(crate) fn date(raw: &str) -> String {
    let date = raw.split('T').next().unwrap_or_default();
    if date.len() == 10 && date.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        date.into()
    } else {
        String::new()
    }
}

fn sort_assets(mut assets: Vec<Asset>) -> Vec<Asset> {
    let mut seen = HashSet::new();
    assets.retain(|a| seen.insert(a.url.as_str().to_string()));
    assets.sort_by_cached_key(|a| a.name.to_ascii_lowercase());
    assets
}

fn is_gitlab(repo: &Repo) -> bool {
    matches!(repo.forge(), Forge::GitLab | Forge::SelfGitLab)
}

fn is_forgejo(repo: &Repo) -> bool {
    matches!(repo.forge(), Forge::Codeberg | Forge::Forgejo)
}

fn gitlab_projects(repo: &Repo) -> Result<Url, String> {
    Url::parse(&format!("https://{}/api/v4/projects/", repo.host()))
        .map_err(|_| "Invalid GitLab server.".into())
}

pub fn gitlab_api(repo: &Repo) -> Result<Url, String> {
    if !is_gitlab(repo) {
        return Err("Not a GitLab project.".into());
    }
    let mut url = gitlab_projects(repo)?;
    url.path_segments_mut()
        .unwrap()
        .pop_if_empty()
        .push(&repo.project())
        .push("releases");
    url.query_pairs_mut().append_pair("per_page", "50");
    Ok(url)
}

pub fn decode_gitlab(repo: &Repo, bytes: &[u8]) -> Result<Release, String> {
    gitlab_with_options(repo, bytes, &ReleaseOptions::default())
}

fn gitlab_with_options(
    repo: &Repo,
    bytes: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    if !is_gitlab(repo) {
        return Err("Not a GitLab project.".into());
    }
    let list: Vec<GitLabRelease> =
        serde_json::from_slice(bytes).map_err(|_| "GitLab returned unexpected release data.")?;
    choose_release(
        list.into_iter()
            .filter(|r| !r.upcoming_release && valid_tag(&r.tag_name))
            .map(gitlab_candidate),
        options,
    )
}

fn gitlab_candidate(item: GitLabRelease) -> (String, Release) {
    let assets: Vec<_> = item
        .assets
        .into_iter()
        .flat_map(|a| a.links)
        .filter_map(|a| {
            let url = [a.direct_asset_url, a.url]
                .into_iter()
                .flatten()
                .find_map(|link| {
                    let url = Url::parse(&link).ok()?;
                    (secure_url(&url) && url.fragment().is_none()).then_some(url)
                })?;
            let leaf = url.path_segments()?.next_back()?;
            let name = if safe_windows_name(&a.name) {
                a.name
            } else if safe_windows_name(leaf) {
                leaf.to_owned()
            } else {
                return None;
            };
            Some(Asset {
                name,
                url,
                size: 0,
                sha256: None,
            })
        })
        .collect();
    (
        item.name.unwrap_or_default(),
        Release {
            tag: item.tag_name,
            published: date(&item.released_at),
            assets: sort_assets(assets),
            notes: clean_notes(item.description.as_deref().unwrap_or_default()),
        },
    )
}

pub fn decode_codeberg(repo: &Repo, bytes: &[u8]) -> Result<Release, String> {
    codeberg_with_options(repo, bytes, &ReleaseOptions::default())
}

fn codeberg_with_options(
    repo: &Repo,
    bytes: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    if !is_forgejo(repo) {
        return Err("Not a Codeberg or Forgejo project.".into());
    }
    let list: Vec<CodebergRelease> =
        serde_json::from_slice(bytes).map_err(|_| "Codeberg returned unexpected release data.")?;
    choose_release(
        list.into_iter()
            .filter(|r| {
                !r.draft && (options.include_prereleases || !r.prerelease) && valid_tag(&r.tag_name)
            })
            .map(|item| codeberg_candidate(repo, item)),
        options,
    )
}

fn codeberg_candidate(repo: &Repo, item: CodebergRelease) -> (String, Release) {
    let assets: Vec<_> = item
        .assets
        .into_iter()
        .filter_map(|a| {
            if a.size == 0 || !safe_windows_name(&a.name) {
                return None;
            }
            let url = Url::parse(&a.browser_download_url).ok()?;
            let mut expected = Url::parse(&repo.release_index()).ok()?;
            expected
                .path_segments_mut()
                .ok()?
                .push("download")
                .push(&item.tag_name)
                .push(&a.name);
            let mut segments = url.path().split('/').skip(1);
            let (owner, name) = (segments.next()?, segments.next()?);
            if !secure_url(&url)
                || url.host_str() != Some(repo.host())
                || url.query().is_some()
                || url.fragment().is_some()
                || !repo.matches(owner, name)
                || !segments.eq(expected.path().split('/').skip(3))
            {
                return None;
            }
            Some(Asset {
                name: a.name,
                url,
                size: a.size,
                sha256: None,
            })
        })
        .collect();
    (
        item.name.unwrap_or_default(),
        Release {
            tag: item.tag_name,
            published: date(&item.published_at),
            assets: sort_assets(assets),
            notes: clean_notes(item.body.as_deref().unwrap_or_default()),
        },
    )
}

pub fn latest_with_options(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    match repo.forge() {
        Forge::GitHub
        | Forge::SourceForge
        | Forge::Jenkins
        | Forge::SourceHut
        | Forge::Appcast
        | Forge::Html
        | Forge::Itch
        | Forge::Gimp
        | Forge::Vlc
        | Forge::Blender
        | Forge::Krita => Err("Internal error: expected another release source.".into()),
        Forge::GitLab | Forge::SelfGitLab => gitlab_with_options(
            repo,
            &request_json(gitlab_api(repo)?.as_str(), "GitLab")?,
            options,
        ),
        Forge::Codeberg | Forge::Forgejo => codeberg_with_options(
            repo,
            &request_json(
                &format!(
                    "https://{}/api/v1/repos/{}/releases?limit=50",
                    repo.host(),
                    repo.project()
                ),
                repo.host(),
            )?,
            options,
        ),
    }
}

#[derive(Deserialize)]
struct TagCommit {
    created_at: Option<String>,
}
#[derive(Deserialize)]
struct Tag {
    name: String,
    commit: Option<TagCommit>,
}

pub fn decode_tags(bytes: &[u8], options: &ReleaseOptions) -> Result<Release, String> {
    let tags: Vec<Tag> =
        serde_json::from_slice(bytes).map_err(|_| "Unexpected repository tag listing.")?;
    choose_release(
        tags.into_iter()
            .filter(|tag| valid_tag(&tag.name))
            .map(|tag| {
                let published = tag
                    .commit
                    .and_then(|c| c.created_at)
                    .as_deref()
                    .map(date)
                    .unwrap_or_default();
                (
                    tag.name.clone(),
                    Release {
                        tag: tag.name,
                        published,
                        assets: vec![],
                        notes: String::new(),
                    },
                )
            }),
        options,
    )
}

pub fn latest_tag(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    let (url, source) = match repo.forge() {
        Forge::GitHub => (
            format!(
                "https://api.github.com/repos/{}/tags?per_page=30",
                repo.project()
            ),
            "GitHub",
        ),
        Forge::Codeberg | Forge::Forgejo => (
            format!(
                "https://{}/api/v1/repos/{}/tags?limit=50",
                repo.host(),
                repo.project()
            ),
            repo.host(),
        ),
        Forge::GitLab | Forge::SelfGitLab => {
            let mut url = gitlab_projects(repo)?;
            url.path_segments_mut()
                .unwrap()
                .pop_if_empty()
                .push(&repo.project())
                .push("repository")
                .push("tags");
            url.query_pairs_mut().append_pair("per_page", "50");
            (url.to_string(), repo.host())
        }
        _ => return Err("Repository tag tracking isn't available for this source.".into()),
    };
    decode_tags(&request_json(&url, source)?, options)
}
