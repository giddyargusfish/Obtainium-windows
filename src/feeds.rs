//! SourceForge's public RSS feed and explicitly selected Jenkins job artifacts.
//! These adapters expose published file links, not automatic installer trust.
use crate::{
    Asset, Forge, Release, Repo,
    release_options::{ReleaseOptions, choose_release, title_passes},
    request, request_json, safe_windows_name, secure_url,
};
use serde::Deserialize;
use std::collections::HashSet;
use url::Url;

#[derive(Deserialize)]
struct Build {
    number: u64,
    #[serde(default)]
    artifacts: Vec<Artifact>,
    description: Option<String>,
}
#[derive(Deserialize)]
struct Artifact {
    #[serde(rename = "relativePath")]
    relative_path: String,
    #[serde(rename = "fileName")]
    file_name: String,
}

pub fn decode_jenkins(
    repo: &Repo,
    bytes: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    if repo.forge() != Forge::Jenkins {
        return Err("Not a Jenkins job.".into());
    }
    let raw: Build =
        serde_json::from_slice(bytes).map_err(|_| "Unexpected Jenkins build format.")?;
    if raw.number == 0 {
        return Err("Jenkins did not report a successful build number.".into());
    }
    let tag = raw.number.to_string();
    let base = Url::parse(&repo.release_index()).map_err(|_| "Invalid Jenkins job URL.")?;
    let assets = raw
        .artifacts
        .into_iter()
        .filter_map(|artifact| {
            if !safe_windows_name(&artifact.file_name) {
                return None;
            }
            let parts = artifact.relative_path.split('/').collect::<Vec<_>>();
            if parts.len() > 24
                || parts.last() != Some(&artifact.file_name.as_str())
                || parts.iter().any(|s| {
                    s.is_empty()
                        || *s == "."
                        || *s == ".."
                        || s.contains(['%', '\\', ':'])
                        || s.chars().any(char::is_control)
                })
            {
                return None;
            }
            let mut link = base.clone();
            link.path_segments_mut()
                .ok()?
                .push(&tag)
                .push("artifact")
                .extend(parts);
            Some(Asset {
                name: artifact.file_name,
                url: link,
                size: 0,
                sha256: None,
            })
        })
        .collect();
    choose_release(
        [(
            tag.clone(),
            Release {
                tag,
                published: String::new(),
                assets,
                notes: crate::forges::clean_notes(raw.description.as_deref().unwrap_or_default()),
            },
        )],
        options,
    )
}

pub fn decode_sourceforge(
    repo: &Repo,
    bytes: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    if repo.forge() != Forge::SourceForge {
        return Err("Not a SourceForge project.".into());
    }
    let utf8 = std::str::from_utf8(bytes).map_err(|_| "Unexpected SourceForge feed encoding.")?;
    let xml = roxmltree::Document::parse(utf8).map_err(|_| "Unexpected SourceForge RSS feed.")?;
    let mut release_list: Vec<(String, Release)> = vec![];
    let mut urls = HashSet::new();
    let project_name = repo.project();
    let id = project_name.split('/').next_back().unwrap_or_default();
    let release_version = regex::Regex::new(r"^[vV]?[0-9]{1,10}(\.[0-9]+)+([.\-][A-Za-z0-9]+)*$")
        .expect("static version expression");
    let scope = repo
        .file_scope()
        .split('/')
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>();
    for item in xml
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .take(300)
    {
        let Some(link) = item
            .children()
            .find(|x| x.has_tag_name("guid"))
            .and_then(|node| node.text())
        else {
            continue;
        };
        let Ok(url) = Url::parse(link.trim()) else {
            continue;
        };
        if !secure_url(&url)
            || url.host_str() != Some("sourceforge.net")
            || url.query().is_some()
            || url.fragment().is_some()
        {
            continue;
        }
        let Some(parts) = url.path_segments().map(Iterator::collect::<Vec<_>>) else {
            continue;
        };
        if parts.len() < 6
            || parts[..3] != ["projects", id, "files"]
            || parts.last() != Some(&"download")
        {
            continue;
        }
        let Some(name) = crate::sf_component(parts[parts.len() - 2]) else {
            continue;
        };
        let Some(directories) = parts[3..parts.len() - 2]
            .iter()
            .map(|s| crate::sf_component(s))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if !directories
            .iter()
            .map(String::as_str)
            .take(scope.len())
            .eq(scope.iter().copied())
            || !safe_windows_name(&name)
        {
            continue;
        }
        let mut versions = directories
            .iter()
            .map(String::as_str)
            .filter(|s| release_version.is_match(s));
        let Some(tag) = versions.next() else { continue };
        if versions.any(|x| x != tag) || !urls.insert(url.as_str().to_string()) {
            continue;
        }
        let index = release_list
            .iter()
            .position(|(_, r)| r.tag == tag)
            .unwrap_or(release_list.len());
        if index == release_list.len() {
            release_list.push((
                tag.into(),
                Release {
                    tag: tag.into(),
                    published: String::new(),
                    notes: String::new(),
                    assets: vec![],
                },
            ));
        }
        let size = item
            .children()
            .find_map(|node| {
                if !node.has_tag_name(("http://video.search.yahoo.com/mrss/", "content"))
                    || node.attribute("url") != Some(url.as_str())
                {
                    return None;
                }
                node.attribute("filesize")?.parse::<u64>().ok()
            })
            .unwrap_or(0);
        release_list[index].1.assets.push(Asset {
            name,
            url,
            size,
            sha256: None,
        });
    }
    choose_release(release_list, options)
}

#[derive(Deserialize)]
struct SourceForgeBest {
    release: Option<SourceForgeFile>,
    #[serde(default)]
    platform_releases: std::collections::HashMap<String, Option<SourceForgeFile>>,
}

#[derive(Deserialize)]
struct SourceForgeFile {
    filename: String,
    bytes: u64,
    sha256sum: Option<String>,
}

/// Only enrich entries already selected from the exact project's feed. Ignore
/// best_release's mirror URLs (some are HTTP) and all weak digest fields.
pub fn attach_sourceforge_digests(repo: &Repo, release: &mut Release, response: &[u8]) {
    if repo.forge() != Forge::SourceForge {
        return;
    }
    let Ok(mut best) = serde_json::from_slice::<SourceForgeBest>(response) else {
        return;
    };
    let Some(mut base) =
        Url::parse(&format!("https://sourceforge.net/{}/files", repo.project())).ok()
    else {
        return;
    };
    let mut verified = std::collections::HashMap::new();
    for row in [
        best.release,
        best.platform_releases.remove("windows").flatten(),
    ]
    .into_iter()
    .flatten()
    {
        if row.bytes == 0 || row.bytes > crate::download::MAX_BYTES {
            continue;
        }
        let Some(hash) = row
            .sha256sum
            .as_deref()
            .and_then(|s| crate::download::parse_sha256(&format!("sha256:{s}")))
        else {
            continue;
        };
        let Some(filename) = row.filename.strip_prefix('/') else {
            continue;
        };
        if filename.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || part.contains(['\\', ':'])
                || part.chars().any(char::is_control)
        }) {
            continue;
        }
        {
            let Ok(mut path) = base.path_segments_mut() else {
                continue;
            };
            path.extend(filename.split('/')).push("download");
        }
        let expected = (row.bytes, hash);
        verified
            .entry(base.clone())
            .and_modify(|existing| {
                if *existing != Some(expected) {
                    *existing = None;
                }
            })
            .or_insert(Some(expected));
        let Ok(mut path) = base.path_segments_mut() else {
            break;
        };
        for _ in 0..filename.split('/').count() + 1 {
            path.pop();
        }
    }
    for asset in &mut release.assets {
        if let Some(&(size, hash)) = verified.get(&asset.url).and_then(Option::as_ref)
            && asset.size == size
        {
            asset.sha256 = Some(hash);
        }
    }
}

pub fn sourcehut_refs(repo: &Repo, bytes: &[u8]) -> Result<Vec<(String, Url)>, String> {
    if repo.forge() != Forge::SourceHut {
        return Err("Not a SourceHut repository.".into());
    }
    let xml = std::str::from_utf8(bytes).map_err(|_| "Unexpected SourceHut feed encoding.")?;
    let document = roxmltree::Document::parse(xml).map_err(|_| "Unexpected SourceHut RSS feed.")?;
    let project = repo.project();
    let prefix = format!("/{project}/refs/");
    let mut seen = HashSet::new();
    let mut entries = vec![];
    for item in document
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .take(20)
    {
        let get = |label: &str| {
            item.children()
                .find(|n| n.has_tag_name(label))
                .and_then(|n| n.text())
                .map(str::trim)
        };
        let Some(tag) = get("title").filter(|t| crate::forges::valid_tag(t)) else {
            continue;
        };
        let Some(url) = get("guid").and_then(|s| Url::parse(s).ok()) else {
            continue;
        };
        if secure_url(&url)
            && url.host_str() == Some("git.sr.ht")
            && url.path().starts_with(&prefix)
            && url.query().is_none()
            && url.fragment().is_none()
            && seen.insert(url.as_str().to_string())
        {
            entries.push((tag.to_owned(), url));
        }
        if entries.len() == 6 {
            break;
        }
    }
    Ok(entries)
}

pub fn sourcehut_assets(page: &Url, bytes: &[u8]) -> Result<Vec<Asset>, String> {
    let html = std::str::from_utf8(bytes).map_err(|_| "Unexpected SourceHut release encoding.")?;
    let doc = scraper::Html::parse_document(html);
    let anchors = scraper::Selector::parse("a[href]").expect("static link selector");
    let mut found = HashSet::new();
    Ok(doc
        .select(&anchors)
        .take(3000)
        .filter_map(|a| {
            let url = page.join(a.value().attr("href")?).ok()?;
            if !secure_url(&url)
                || url.fragment().is_some()
                || !found.insert(url.as_str().to_string())
            {
                return None;
            }
            let leaf = url.path_segments()?.next_back()?;
            if !safe_windows_name(leaf) {
                return None;
            }
            // SourceHut repository source archives are not Windows packages.
            if leaf.to_ascii_lowercase().ends_with(".zip")
                && ["/archive/", "/refs/archive/"]
                    .iter()
                    .any(|part| url.path().contains(part))
            {
                return None;
            }
            Some(Asset {
                name: leaf.into(),
                url,
                size: 0,
                sha256: None,
            })
        })
        .collect())
}

fn sourcehut_latest(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    let rss = request(
        &format!("{}/rss.xml", repo.release_index()),
        "SourceHut",
        "application/rss+xml,application/xml,text/xml",
    )?;
    let entries = sourcehut_refs(repo, &rss)?;
    let title = crate::release_options::compile_rule(&options.release_filter)?;
    let mut first = None;
    for (tag, url) in entries {
        if title
            .as_ref()
            .is_some_and(|rule| !title_passes(rule, options.invert_release_filter, &tag, &tag))
        {
            continue;
        }
        let asset_page = request(url.as_str(), "SourceHut", "text/html")?;
        let assets = sourcehut_assets(&url, &asset_page)?;
        let candidate = Release {
            tag: tag.clone(),
            published: String::new(),
            assets,
            notes: String::new(),
        };
        let pick = choose_release([(tag, candidate)], options)?;
        if !options.fallback_to_older_release || !pick.assets.is_empty() {
            return Ok(pick);
        }
        if first.is_none() {
            first = Some(pick);
        }
    }
    first.ok_or("No SourceHut release matched these source options.".into())
}

const SPARKLE: &str = "http://www.andymatuschak.org/xml-namespaces/sparkle";

/// Publisher WinSparkle compatibility data is useful for review. Without the
/// publisher's authentic verification key no signatures are trusted here, and
/// installer arguments from the feed are deliberately never executed.
pub fn decode_appcast(
    repo: &Repo,
    bytes: &[u8],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    if repo.forge() != Forge::Appcast {
        return Err("Not a publisher appcast.".into());
    }
    let base = Url::parse(&repo.release_index()).map_err(|_| "Invalid publisher appcast URL.")?;
    let xml = std::str::from_utf8(bytes).map_err(|_| "Unsupported publisher feed encoding.")?;
    let document =
        roxmltree::Document::parse(xml).map_err(|_| "Unexpected publisher appcast XML.")?;
    let mut releases = vec![];
    for item in document
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .take(50)
    {
        let sparkle_text = |name| {
            item.children()
                .find(|x| x.has_tag_name((SPARKLE, name)))
                .and_then(|n| n.text())
                .map(str::trim)
        };
        let title = item
            .children()
            .find(|x| x.has_tag_name("title"))
            .and_then(|x| x.text())
            .map(str::trim)
            .unwrap_or_default();
        let mut versions = HashSet::new();
        let mut notes = Vec::new();
        let mut assets = Vec::new();
        let mut seen = HashSet::new();
        if let Some(minimum) = sparkle_text("minimumSystemVersion")
            .filter(|s| s.len() < 40 && s.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
        {
            notes.push(format!(
                "Publisher-declared minimum Windows version: {minimum}."
            ));
        }
        for tag in item
            .children()
            .filter(|n| n.has_tag_name("enclosure"))
            .take(36)
        {
            let platform = tag.attribute((SPARKLE, "os"));
            if platform.is_some_and(|os| {
                !matches!(
                    os,
                    "windows" | "windows-x86" | "windows-x64" | "windows-arm64"
                )
            }) {
                continue;
            }
            let Some(url) = tag.attribute("url").and_then(|path| base.join(path).ok()) else {
                continue;
            };
            if !secure_url(&url)
                || url.fragment().is_some()
                || !seen.insert(url.as_str().to_owned())
            {
                continue;
            }
            let Some(name) = url.path_segments().and_then(|mut parts| parts.next_back()) else {
                continue;
            };
            if !safe_windows_name(name)
                || (platform.is_none() && name.to_ascii_lowercase().ends_with(".zip"))
            {
                continue;
            }
            let version = sparkle_text("version").or_else(|| tag.attribute((SPARKLE, "version")));
            let Some(version) = version.filter(|s| crate::forges::valid_tag(s)) else {
                continue;
            };
            versions.insert(version.to_owned());
            if let Some(platform) = platform {
                notes.push(format!("{name}: publisher label {platform}."));
            }
            assets.push(Asset {
                name: name.into(),
                url,
                size: tag
                    .attribute("length")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0),
                sha256: None,
            });
        }
        if versions.len() != 1 {
            continue;
        }
        let tag = versions.into_iter().next().unwrap_or_default();
        if let Some(description) = item
            .children()
            .find(|x| x.has_tag_name("description"))
            .and_then(|x| x.text())
        {
            notes.push(crate::forges::clean_notes(description));
        }
        releases.push((
            title.to_owned(),
            Release {
                tag,
                published: String::new(),
                assets,
                notes: notes.join("\n"),
            },
        ));
    }
    choose_release(releases, options)
}

pub fn latest_with_options(repo: &Repo, options: &ReleaseOptions) -> Result<Release, String> {
    match repo.forge() {
        Forge::Jenkins => {
            let url = format!("{}/lastSuccessfulBuild/api/json", repo.release_index());
            decode_jenkins(repo, &request_json(&url, "Jenkins")?, options)
        }
        Forge::SourceHut => sourcehut_latest(repo, options),
        Forge::Appcast => decode_appcast(
            repo,
            &request(
                &repo.release_index(),
                "Publisher appcast",
                "application/rss+xml,application/xml,text/xml",
            )?,
            options,
        ),
        Forge::SourceForge => {
            let mut url = Url::parse(&format!("https://sourceforge.net/{}/rss", repo.project()))
                .map_err(|_| "Invalid SourceForge URL.")?;
            url.query_pairs_mut()
                .append_pair("path", &format!("/{}", repo.file_scope()));
            let mut release = decode_sourceforge(
                repo,
                &request(
                    url.as_str(),
                    "SourceForge",
                    "application/rss+xml,application/xml,text/xml",
                )?,
                options,
            )?;
            if !release.assets.is_empty() {
                let metadata = format!(
                    "https://sourceforge.net/{}/best_release.json",
                    repo.project()
                );
                if let Ok(response) = request_json(&metadata, "SourceForge") {
                    attach_sourceforge_digests(repo, &mut release, &response);
                }
            }
            Ok(release)
        }
        _ => Err("Internal error: expected a feed source.".into()),
    }
}
