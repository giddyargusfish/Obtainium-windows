pub mod age_batch;
pub mod age_preferences;
#[cfg(feature = "qa-fixtures")]
pub mod appearance;
pub mod background;
pub mod blender;
pub mod check_preferences;
pub mod compat;
pub mod discovery;
pub mod download;
pub mod feeds;
pub mod file_history;
pub mod foreground_release;
mod forge_license;
pub mod forges;
pub mod github_metadata;
pub mod github_stars;
pub mod github_window;
pub mod html_source;
pub mod installed;
pub mod itch;
pub mod krita;
#[cfg(feature = "qa-fixtures")]
pub mod material_view;
pub mod organization;
pub mod page;
pub mod periodic;
pub mod publishers;
pub mod rate_limit;
pub mod release_age;
pub mod release_binding;
pub mod release_options;
pub mod source_link;
pub mod source_policy;
pub mod translation;
pub mod versioning;
pub mod view;

use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    #[default]
    GitHub,
    GitLab,
    Codeberg,
    SourceForge,
    Jenkins,
    SourceHut,
    Appcast,
    Gimp,
    Vlc,
    Krita,
    Blender,
    /// A publisher page read with upstream's HTML source rules at their defaults.
    Html,
    Itch,
    /// A GitLab server other than gitlab.com, entered explicitly.
    SelfGitLab,
    /// A Forgejo or Gitea server other than codeberg.org, entered explicitly.
    Forgejo,
}

impl Forge {
    pub fn allows_installer(self) -> bool {
        matches!(self, Self::GitHub | Self::SourceForge)
    }

    pub fn publisher_review(self) -> Option<&'static str> {
        match self {
            Self::Gimp => Some("GIMP"),
            Self::Vlc => Some("VideoLAN"),
            Self::Krita => Some("Krita"),
            Self::Blender => Some("Blender"),
            Self::GitLab | Self::Codeberg => Some("the publisher"),
            _ => None,
        }
    }

    pub fn host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::GitLab => "gitlab.com",
            Self::Codeberg => "codeberg.org",
            Self::SourceForge => "sourceforge.net",
            Self::Jenkins => "Jenkins",
            Self::SourceHut => "git.sr.ht",
            Self::Appcast => "Publisher appcast",
            Self::Gimp => "www.gimp.org",
            Self::Vlc => "www.videolan.org",
            Self::Krita => "krita.org",
            Self::Blender => "www.blender.org",
            Self::Html => "Publisher page",
            Self::Itch => "itch.io",
            Self::SelfGitLab => "Self-hosted GitLab",
            Self::Forgejo => "Self-hosted Forgejo",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Eq, PartialEq)]
pub struct Repo {
    #[serde(default)]
    forge: Forge,
    owner: String,
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    scope: String,
}

impl Repo {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if let Some(feed) = text.strip_prefix("appcast:") {
            return Self::appcast(feed);
        }
        if let Some(project) = text.strip_prefix("gitlab:") {
            return Self::self_hosted(Forge::SelfGitLab, project);
        }
        if let Some(project) = text.strip_prefix("forgejo:") {
            return Self::self_hosted(Forge::Forgejo, project);
        }
        if let Some(page) = text.strip_prefix("html:") {
            return Self::html(page);
        }
        if let Some(job) = text.strip_prefix("jenkins:") {
            return Self::jenkins(job);
        }
        let expanded = if text.contains("://") {
            text.to_owned()
        } else if [
            "github.com/",
            "www.github.com/",
            "gitlab.com/",
            "www.gitlab.com/",
            "codeberg.org/",
            "www.codeberg.org/",
            "sourceforge.net/",
            "www.sourceforge.net/",
            "git.sr.ht/",
            "www.gimp.org/",
            "gimp.org/",
            "www.videolan.org/",
            "videolan.org/",
            "update.videolan.org/",
            "krita.org/",
            "www.krita.org/",
            "apps.kde.org/",
            "download.kde.org/",
            "www.blender.org/",
            "blender.org/",
            "developer.blender.org/",
        ]
        .iter()
        .any(|h| text.starts_with(h))
            || (text.split_once('/')).is_some_and(|(host, _)| host.ends_with(".itch.io"))
        {
            format!("https://{text}")
        } else {
            format!("https://github.com/{text}")
        };
        let url = Url::parse(&expanded).map_err(|_| "Enter a public repository URL.")?;
        if !secure_url(&url) {
            return Err("Enter a secure HTTPS repository URL.".into());
        }
        let forge = match url.host_str() {
            Some("github.com" | "www.github.com") => Forge::GitHub,
            Some("gitlab.com" | "www.gitlab.com") => Forge::GitLab,
            Some("codeberg.org" | "www.codeberg.org") => Forge::Codeberg,
            Some("sourceforge.net" | "www.sourceforge.net") => return Self::sourceforge(&url),
            Some("git.sr.ht") => return Self::sourcehut(&url),
            Some(host) if host.ends_with(".itch.io") => return Self::itch(&url),
            Some("gimp.org" | "www.gimp.org") => {
                if url.query().is_none()
                    && url.fragment().is_none()
                    && matches!(
                        url.path(),
                        "/" | "/downloads" | "/downloads/" | "/gimp_versions.json"
                    )
                {
                    return Ok(Self {
                        forge: Forge::Gimp,
                        owner: "gimp".into(),
                        name: "gimp".into(),
                        scope: String::new(),
                    });
                }
                return Err("Use GIMP’s official downloads or release feed URL.".into());
            }
            Some("videolan.org" | "www.videolan.org" | "update.videolan.org") => {
                if url.query().is_none()
                    && url.fragment().is_none()
                    && publishers::vlc_source_url(&url)
                {
                    return Ok(Self {
                        forge: Forge::Vlc,
                        owner: "videolan".into(),
                        name: "vlc".into(),
                        scope: String::new(),
                    });
                }
                return Err(
                    "Use VideoLAN's official VLC for Windows page or Windows update feed.".into(),
                );
            }
            Some("krita.org" | "www.krita.org" | "apps.kde.org" | "download.kde.org") => {
                if url.query().is_none() && url.fragment().is_none() && krita::source_url(&url) {
                    return Ok(Self {
                        forge: Forge::Krita,
                        owner: "kde".into(),
                        name: "krita".into(),
                        scope: String::new(),
                    });
                }
                return Err("Use Krita's official downloads page or its KDE release feed.".into());
            }
            Some("blender.org" | "www.blender.org" | "developer.blender.org") => {
                if url.query().is_none() && url.fragment().is_none() && blender::source_url(&url) {
                    return Ok(Self {
                        forge: Forge::Blender,
                        owner: "blender".into(),
                        name: "blender".into(),
                        scope: String::new(),
                    });
                }
                return Err("Use Blender's official downloads page or release notes index.".into());
            }
            _ => return Err("Enter a GitHub, GitLab.com or Codeberg repository URL.".into()),
        };
        let mut segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
        if forge == Forge::GitLab {
            if let Some(split) = segments.iter().position(|s| *s == "-") {
                if segments.get(split + 1) != Some(&"releases") {
                    return Err("Enter the GitLab project or releases URL.".into());
                }
                segments.truncate(split);
            }
        } else if segments.len() > 2 {
            if segments[2] != "releases" {
                return Err("Enter the project or releases URL.".into());
            }
            segments.truncate(2);
        }
        let name = segments.pop().unwrap_or_default();
        let name = name.strip_suffix(".git").unwrap_or(name);
        if segments.is_empty()
            || segments.len() > 20
            || !repo_component(name)
            || !segments.iter().all(|s| repo_component(s))
        {
            return Err("Enter a GitHub, GitLab.com or Codeberg repository URL.".into());
        }
        Ok(Self {
            forge,
            owner: segments.join("/").to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
            scope: String::new(),
        })
    }

    fn sourceforge(url: &Url) -> Result<Self, String> {
        let parts = url
            .path_segments()
            .ok_or("Enter a SourceForge project URL.")?
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>();
        if !matches!(parts.first(), Some(&"projects" | &"p"))
            || !parts.get(1).is_some_and(|x| repo_component(x))
        {
            return Err("Enter a SourceForge project URL.".into());
        }
        if url.query().is_some()
            || url.fragment().is_some()
            || (parts.len() > 2 && parts.get(2) != Some(&"files"))
            || parts.len() > 25
        {
            return Err("Enter the SourceForge project or an unambiguous Files folder URL.".into());
        }
        let scope = parts
            .get(3..)
            .unwrap_or_default()
            .iter()
            .map(|s| sf_component(s))
            .collect::<Option<Vec<_>>>()
            .ok_or("SourceForge folder has an unsupported name.")?
            .join("/");
        Ok(Self {
            forge: Forge::SourceForge,
            owner: "projects".into(),
            name: parts[1].to_ascii_lowercase(),
            scope,
        })
    }

    fn sourcehut(url: &Url) -> Result<Self, String> {
        let parts = url
            .path_segments()
            .ok_or("Enter a SourceHut repository URL.")?
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let owner = parts
            .first()
            .and_then(|s| s.strip_prefix('~'))
            .filter(|s| repo_component(s))
            .ok_or("Enter a SourceHut repository URL with a ~owner.")?;
        let project = parts
            .get(1)
            .filter(|s| repo_component(s))
            .ok_or("Enter the SourceHut project name.")?;
        if parts.len() > 2 && parts.get(2) != Some(&"refs") {
            return Err("Enter the SourceHut repository or refs URL.".into());
        }
        Ok(Self {
            forge: Forge::SourceHut,
            owner: format!("~{owner}"),
            name: (*project).into(),
            scope: String::new(),
        })
    }

    fn appcast(feed: &str) -> Result<Self, String> {
        let url =
            Url::parse(feed).map_err(|_| "Enter appcast:https://publisher.example/appcast.xml.")?;
        if !secure_url(&url)
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path().len() > 1200
        {
            return Err(
                "Enter a public HTTPS publisher appcast without a query or credentials.".into(),
            );
        }
        let leaf = url
            .path_segments()
            .and_then(|mut p| p.rfind(|s| !s.is_empty()))
            .ok_or("Enter the exact publisher appcast feed URL.")?;
        Ok(Self {
            forge: Forge::Appcast,
            owner: url.host_str().unwrap_or_default().into(),
            name: leaf.into(),
            scope: url.to_string(),
        })
    }

    /// A project on a server the user names. The server is kept in `scope`.
    fn self_hosted(forge: Forge, project: &str) -> Result<Self, String> {
        let wrong = || {
            "Enter gitlab:https://host/group/project or forgejo:https://host/owner/project."
                .to_owned()
        };
        let url = Url::parse(project).map_err(|_| wrong())?;
        // A named public-looking host: not an address, `localhost` or a bare name.
        let host = url
            .domain()
            .filter(|host| host.contains('.') && !host.ends_with('.'))
            .ok_or_else(wrong)?;
        let public = [
            "github.com",
            "www.github.com",
            "gitlab.com",
            "www.gitlab.com",
            "codeberg.org",
            "www.codeberg.org",
        ];
        if !secure_url(&url)
            || url.query().is_some()
            || url.fragment().is_some()
            || public.contains(&host)
        {
            return Err(wrong());
        }
        let mut segments: Vec<_> = url.path().trim_matches('/').split('/').collect();
        if forge == Forge::SelfGitLab {
            if let Some(split) = segments.iter().position(|s| *s == "-") {
                if segments.get(split + 1) != Some(&"releases") {
                    return Err(wrong());
                }
                segments.truncate(split);
            }
        } else if segments.len() == 3 && segments[2] == "releases" {
            segments.truncate(2);
        }
        let name = segments.pop().unwrap_or_default();
        let name = name.strip_suffix(".git").unwrap_or(name);
        let depth = if forge == Forge::Forgejo { 1 } else { 20 };
        if segments.is_empty()
            || segments.len() > depth
            || !repo_component(name)
            || !segments.iter().all(|s| repo_component(s))
        {
            return Err(wrong());
        }
        Ok(Self {
            forge,
            owner: segments.join("/").to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
            scope: host.into(),
        })
    }

    /// The server that holds the project.
    pub fn host(&self) -> &str {
        match self.forge {
            Forge::SelfGitLab | Forge::Forgejo => &self.scope,
            forge => forge.host(),
        }
    }

    fn html(page: &str) -> Result<Self, String> {
        let url = Url::parse(page)
            .ok()
            .filter(|url| {
                secure_url(url)
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.as_str().len() <= 1200
            })
            .ok_or(
                "Enter html:https://publisher.example/downloads without a query or credentials.",
            )?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let leaf = url
            .path_segments()
            .and_then(|mut parts| parts.rfind(|s| !s.is_empty()))
            .unwrap_or(&host);
        Ok(Self {
            forge: Forge::Html,
            name: leaf.into(),
            owner: host,
            scope: url.to_string(),
        })
    }

    fn itch(url: &Url) -> Result<Self, String> {
        let url = itch::project(url.as_str())?;
        let author = url
            .host_str()
            .and_then(|host| host.strip_suffix(".itch.io"))
            .unwrap_or_default();
        let name = url.path().trim_start_matches('/').to_ascii_lowercase();
        if !repo_component(&name) {
            return Err("Use an address like https://author.itch.io/project.".into());
        }
        Ok(Self {
            forge: Forge::Itch,
            owner: author.into(),
            name,
            scope: String::new(),
        })
    }

    fn jenkins(job: &str) -> Result<Self, String> {
        let url = Url::parse(job).map_err(|_| "Enter jenkins:https://host/job/name.")?;
        if !secure_url(&url) || url.query().is_some() || url.fragment().is_some() {
            return Err(
                "Use a secure Jenkins job URL without credentials, a query or a fragment.".into(),
            );
        }
        let parts = url
            .path_segments()
            .ok_or("Enter a Jenkins job URL.")?
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>();
        let first = parts
            .iter()
            .position(|p| *p == "job")
            .ok_or("Enter the exact Jenkins job URL.")?;
        if parts.len() > 32
            || parts[..first].iter().any(|x| !repo_component(x))
            || parts[first..].len() % 2 != 0
            || !parts[first..]
                .as_chunks::<2>()
                .0
                .iter()
                .all(|q| q[0] == "job" && repo_component(q[1]))
        {
            return Err("Enter the exact Jenkins job URL, including any job folders.".into());
        }
        Ok(Self {
            forge: Forge::Jenkins,
            owner: url.host_str().unwrap_or_default().into(),
            name: parts.last().unwrap_or(&"").to_string(),
            scope: parts.join("/"),
        })
    }

    pub fn file_scope(&self) -> &str {
        &self.scope
    }

    pub fn forge(&self) -> Forge {
        self.forge
    }
    pub fn project(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
    pub fn display_title(&self) -> String {
        match self.forge {
            Forge::Gimp => "GIMP".into(),
            Forge::Vlc => "VLC".into(),
            Forge::Krita => "Krita".into(),
            Forge::Blender => "Blender".into(),
            _ => self.key(),
        }
    }
    pub fn key(&self) -> String {
        match self.forge {
            Forge::GitHub => self.project(),
            Forge::Jenkins => format!("jenkins:{}", self.release_index()),
            Forge::Appcast => format!("appcast:{}", self.release_index()),
            Forge::Html => format!("html:{}", self.release_index()),
            Forge::SelfGitLab => format!("gitlab:https://{}/{}", self.scope, self.project()),
            Forge::Forgejo => format!("forgejo:https://{}/{}", self.scope, self.project()),
            Forge::SourceForge
            | Forge::Gimp
            | Forge::Vlc
            | Forge::Krita
            | Forge::Blender
            | Forge::Itch => self.release_index(),
            _ => format!("{}/{}", self.forge.host(), self.project()),
        }
    }

    pub fn release_index(&self) -> String {
        if self.forge == Forge::Gimp {
            return publishers::GIMP_DOWNLOADS.into();
        }
        if self.forge == Forge::Vlc {
            return publishers::VLC_DOWNLOADS.into();
        }
        if self.forge == Forge::Krita {
            return krita::DOWNLOADS.into();
        }
        if self.forge == Forge::Blender {
            return blender::DOWNLOADS.into();
        }
        if self.forge == Forge::Itch {
            return format!("https://{}.itch.io/{}", self.owner, self.name);
        }
        if matches!(self.forge, Forge::Appcast | Forge::Html) {
            return self.scope.clone();
        }
        if self.forge == Forge::Jenkins {
            return format!("https://{}/{}", self.owner, self.scope);
        }
        if self.forge == Forge::SourceHut {
            return format!("https://git.sr.ht/{}/refs", self.project());
        }
        if self.forge == Forge::SourceForge {
            let mut url = Url::parse(&format!(
                "https://sourceforge.net/{}/files/",
                self.project()
            ))
            .expect("valid SourceForge project URL");
            if !self.scope.is_empty() {
                url.path_segments_mut()
                    .expect("SourceForge URL with path")
                    .pop_if_empty()
                    .extend(self.scope.split('/'));
            }
            return url.to_string();
        }
        format!(
            "https://{}/{}/{prefix}releases",
            self.host(),
            self.project(),
            prefix = if matches!(self.forge, Forge::GitLab | Forge::SelfGitLab) {
                "-/"
            } else {
                ""
            }
        )
    }

    fn api_url(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.project()
        )
    }

    fn matches(&self, owner: &str, name: &str) -> bool {
        self.owner.eq_ignore_ascii_case(owner) && self.name.eq_ignore_ascii_case(name)
    }
}

fn repo_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn sf_component(encoded: &str) -> Option<String> {
    if encoded.is_empty() || encoded.len() > 600 {
        return None;
    }
    let mut out = Vec::with_capacity(encoded.len());
    let mut input = encoded.bytes();
    fn hex(b: u8) -> Option<u8> {
        char::from(b).to_digit(16).map(|n| n as u8)
    }
    while let Some(b) = input.next() {
        out.push(if b == b'%' {
            hex(input.next()?)? * 16 + hex(input.next()?)?
        } else {
            b
        });
    }
    let name = String::from_utf8(out).ok()?;
    (name.len() <= 255
        && !matches!(name.trim(), "" | "." | "..")
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._+-()".contains(c)))
    .then_some(name)
}

fn secure_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: Url,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

impl Asset {
    pub fn architecture(&self) -> &'static str {
        compat::architecture(&self.name).map_or("arch not detected", compat::Architecture::label)
    }

    pub fn has_verification(&self) -> bool {
        // Review links can carry exact package metadata, but the URL is a
        // publisher page rather than a URL for the verified package bytes.
        ![
            publishers::VLC_DOWNLOADS,
            krita::DOWNLOADS,
            blender::DOWNLOADS,
        ]
        .contains(&self.url.as_str())
            && self.sha256.is_some()
            && self.size > 0
            && self.size <= download::MAX_BYTES
    }

    pub fn description(&self) -> String {
        let size = if self.size == 0 {
            "size not reported".into()
        } else {
            format!("{:.1} MiB", self.size as f64 / 1048576.0)
        };
        format!("{}   |   {}   |   {size}", self.name, self.architecture())
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Release {
    pub tag: String,
    pub published: String,
    pub assets: Vec<Asset>,
    pub notes: String,
}

#[derive(Deserialize, PartialEq, Eq)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    published_at: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<ApiAsset>,
    #[serde(default)]
    body: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    state: String,
    #[serde(default)]
    digest: Option<String>,
}

pub(crate) fn safe_windows_name(name: &str) -> bool {
    let mut parts = name.rsplitn(2, '.');
    let ext = parts.next().unwrap_or_default().to_ascii_lowercase();
    matches!(ext.as_str(), "exe" | "msi" | "msix" | "msixbundle" | "appx" | "appxbundle" | "zip")
        && parts.next().is_some_and(|stem| !stem.is_empty())
        && name.len() <= 255
        && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '|' | '"' | '?' | '*' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn validate_asset(repo: &Repo, tag: &str, a: ApiAsset) -> Option<Asset> {
    if a.state != "uploaded" || a.size == 0 || !safe_windows_name(&a.name) {
        return None;
    }
    let mut expected = Url::parse(&format!(
        "https://github.com/{}/releases/download/",
        repo.key()
    ))
    .ok()?;
    expected
        .path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(tag)
        .push(&a.name);
    let url = Url::parse(&a.browser_download_url).ok()?;
    let mut segments = url.path().split('/').skip(1);
    let (owner, name) = (segments.next()?, segments.next()?);
    let expected_tail = expected.path().split('/').skip(3);
    if !secure_url(&url)
        || !matches!(url.host_str(), Some("github.com" | "www.github.com"))
        || url.query().is_some()
        || url.fragment().is_some()
        || !repo.matches(owner, name)
        || !segments.eq(expected_tail)
    {
        return None;
    }
    Some(Asset {
        name: a.name,
        url: expected,
        size: a.size,
        sha256: a.digest.as_deref().and_then(download::parse_sha256),
    })
}

pub fn decode(repo: &Repo, body: &[u8]) -> Result<Release, String> {
    let raw: ApiRelease =
        serde_json::from_slice(body).map_err(|_| "GitHub returned unexpected release data.")?;
    release_options::choose_release(
        github_candidate(repo, raw, false),
        &release_options::ReleaseOptions::default(),
    )
}

pub fn decode_github_list(
    repo: &Repo,
    body: &[u8],
    options: &release_options::ReleaseOptions,
) -> Result<Release, String> {
    let raw: Vec<ApiRelease> =
        serde_json::from_slice(body).map_err(|_| "GitHub returned unexpected release data.")?;
    release_options::choose_release(
        raw.into_iter()
            .filter_map(|row| github_candidate(repo, row, options.include_prereleases)),
        options,
    )
}

/// Evaluate exact GitHub release publication times from supplied metadata.
/// This fixture-callable decoder does not fetch, stage, or authorize anything.
pub fn decode_github_list_with_age(
    repo: &Repo,
    body: &[u8],
    options: &release_options::ReleaseOptions,
    minimum_age: release_age::MinimumAge,
    now: std::time::SystemTime,
) -> Result<release_age::Selection, String> {
    let raw = parse_github_list(body)?;
    choose_github_raw_with_age(repo, raw, options, minimum_age, now)
}

fn parse_github_list(body: &[u8]) -> Result<Vec<ApiRelease>, String> {
    serde_json::from_slice(body).map_err(|_| "GitHub returned unexpected release data.".into())
}

fn choose_github_raw_with_age(
    repo: &Repo,
    raw: Vec<ApiRelease>,
    options: &release_options::ReleaseOptions,
    minimum_age: release_age::MinimumAge,
    now: std::time::SystemTime,
) -> Result<release_age::Selection, String> {
    use release_age::{AgeStatus, Selection};
    options.validate()?;
    if options.track_tags {
        return Err("Repository tags are not GitHub release publication timestamps.".into());
    }
    let rows: Vec<_> = raw
        .into_iter()
        .enumerate()
        .filter_map(|(position, row)| {
            let age = minimum_age.at(row.published_at.as_deref(), now);
            github_candidate(repo, row, options.include_prereleases)
                .map(|(label, release)| (label, release, (position, age)))
        })
        .collect();
    let ordinary_position = rows
        .iter()
        .any(|(_, _, (_, age))| matches!(age, AgeStatus::Deferred { .. }))
        .then(|| release_options::choose_candidate(rows.iter().cloned(), options))
        .transpose()?
        .map(|(_, (position, _))| position);
    let (available, deferred): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|(_, _, (_, age))| !matches!(age, AgeStatus::Deferred { .. }));
    if let Ok((release, (position, age))) = release_options::choose_candidate(available, options) {
        return Ok(Selection::Available {
            release,
            age,
            age_displaced: ordinary_position.is_some_and(|ordinary| ordinary != position),
        });
    }
    let (release, (_, AgeStatus::Deferred { review_after })) =
        release_options::choose_candidate(deferred, options)?
    else {
        return Err("Unexpected deferred release state.".into());
    };
    Ok(Selection::Deferred {
        tag: release.tag,
        review_after,
    })
}

fn github_candidate(
    repo: &Repo,
    raw: ApiRelease,
    include_prereleases: bool,
) -> Option<(String, Release)> {
    if repo.forge != Forge::GitHub
        || raw.draft
        || (raw.prerelease && !include_prereleases)
        || !forges::valid_tag(&raw.tag_name)
    {
        return None;
    }
    let title = raw.name.unwrap_or_default();
    let mut assets: Vec<_> = raw
        .assets
        .into_iter()
        .filter_map(|a| validate_asset(repo, &raw.tag_name, a))
        .collect();
    assets.sort_by_cached_key(|a| a.name.to_ascii_lowercase());
    let published = raw
        .published_at
        .as_deref()
        .map(forges::date)
        .unwrap_or_default();
    Some((
        title,
        Release {
            tag: raw.tag_name,
            published,
            assets,
            notes: forges::clean_notes(raw.body.as_deref().unwrap_or_default()),
        },
    ))
}

pub(crate) fn request_json(url: &str, source: &str) -> Result<Vec<u8>, String> {
    request(url, source, "application/json")
}

fn metadata_config(https_only: bool) -> ureq::config::Config {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(18)))
        .max_redirects(0)
        .http_status_as_error(false)
        .https_only(https_only)
        .build()
}

pub(crate) fn request(url: &str, source: &str, content_type: &str) -> Result<Vec<u8>, String> {
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let response = ureq::Agent::new_with_config(metadata_config(false))
        .get(url)
        .header("User-Agent", "Obtainium-Windows/0.1")
        .header("Accept", content_type)
        .call()
        .map_err(|_| {
            format!("Could not reach {source} over HTTPS. Check your connection and try again.")
        })?;
    rate_limit::observe(response.status().as_u16(), response.headers());
    match response.status().as_u16() {
        200 => (),
        301 | 302 | 307 | 308 => {
            return Err("Repository moved. Add the publisher's new repository URL.".into());
        }
        403 | 429 => {
            return Err(format!(
                "{source} denied the request or rate-limited it. Try again later."
            ));
        }
        404 => {
            return Err(format!(
                "{source} found no public release for this repository."
            ));
        }
        code => return Err(format!("{source} returned HTTP {code}. Try again later.")),
    }
    let mut body = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| format!("Could not read the response from {source}."))?;
    if body.len() as u64 > MAX_BYTES {
        return Err(format!("The {source} release response is too large."));
    }
    Ok(body)
}

pub fn latest(repo: &Repo) -> Result<Release, String> {
    latest_with_options(repo, &release_options::ReleaseOptions::default())
}

pub fn latest_with_options(
    repo: &Repo,
    options: &release_options::ReleaseOptions,
) -> Result<Release, String> {
    options.validate()?;
    if options.track_tags {
        return forges::latest_tag(repo, options);
    }
    if repo.forge == Forge::Gimp {
        return publishers::gimp_latest(options);
    }
    if repo.forge == Forge::Vlc {
        return publishers::vlc_latest(options);
    }
    if repo.forge == Forge::Krita {
        return krita::latest(options);
    }
    if repo.forge == Forge::Blender {
        return blender::latest(options);
    }
    if repo.forge == Forge::Html {
        return html_source::latest(repo, options);
    }
    if repo.forge == Forge::Itch {
        return itch::latest(repo, options);
    }
    if matches!(
        repo.forge,
        Forge::SourceForge | Forge::Jenkins | Forge::SourceHut | Forge::Appcast
    ) {
        return feeds::latest_with_options(repo, options);
    }
    if repo.forge != Forge::GitHub {
        return forges::latest_with_options(repo, options);
    }
    if github_uses_list(options) {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=30",
            repo.project()
        );
        return decode_github_list(repo, &request_json(&url, "GitHub")?, options);
    }
    let body = request_json(&repo.api_url(), "GitHub")?;
    let raw: ApiRelease =
        serde_json::from_slice(&body).map_err(|_| "GitHub returned unexpected release data.")?;
    release_options::choose_release(github_candidate(repo, raw, false), options)
}

fn github_uses_list(options: &release_options::ReleaseOptions) -> bool {
    options.include_prereleases
        || options.fallback_to_older_release
        || !options.release_filter.is_empty()
}

#[derive(Debug, Clone, Deserialize, Serialize, Eq, PartialEq)]
pub struct Tracked {
    pub repo: Repo,
    pub recorded_tag: Option<String>,
    #[serde(default)]
    pub installed: Option<InstalledIdentity>,
    #[serde(default)]
    pub skipped_tag: Option<String>,
    #[serde(default)]
    pub exclude_from_background: bool,
    #[serde(default)]
    pub track_only: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "organization::AppLabels::is_empty")]
    pub labels: organization::AppLabels,
    #[serde(default)]
    pub options: release_options::ReleaseOptions,
}

#[derive(Debug, Clone, Deserialize, Serialize, Eq, PartialEq)]
pub struct InstalledIdentity {
    pub id: String,
    pub name: String,
    pub publisher: String,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct InstalledApp {
    pub identity: InstalledIdentity,
    pub version: String,
}

pub fn resolve_installed<'a>(
    identity: &InstalledIdentity,
    apps: &'a [InstalledApp],
) -> Option<&'a InstalledApp> {
    let mut entries = apps
        .iter()
        .filter(|a| a.identity.id.eq_ignore_ascii_case(&identity.id));
    let entry = entries.next()?;
    if entries.next().is_none()
        && entry.identity.publisher == identity.publisher
        && (entry.identity.name == identity.name
            || (identity.id.starts_with(installed::MSI_FAMILY_PREFIX)
                && !identity.publisher.is_empty()))
    {
        Some(entry)
    } else {
        None
    }
}

const MAX_STORE: u64 = 1024 * 1024;

pub fn load(path: &Path) -> Result<Vec<Tracked>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Could not open the saved app list: {e}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read the saved app list: {e}"))?;
    if bytes.len() as u64 > MAX_STORE {
        return Err("Saved app list is too large.".into());
    }
    let rows: Vec<Tracked> =
        serde_json::from_slice(&bytes).map_err(|_| "Saved app list is not valid JSON.")?;
    let mut keys = std::collections::HashSet::new();
    for item in &rows {
        if Repo::parse(&item.repo.key()).ok().as_ref() != Some(&item.repo)
            || item.options.validate().is_err()
            || !item.labels.valid()
            || !keys.insert(item.repo.key())
            || [item.recorded_tag.as_ref(), item.skipped_tag.as_ref()]
                .into_iter()
                .flatten()
                .any(|t| !forges::valid_tag(t))
        {
            return Err("Saved app list contains an invalid or duplicate entry.".into());
        }
    }
    Ok(rows)
}

pub fn save(path: &Path, rows: &[Tracked]) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(rows)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(std::io::Error::other("Saved app list is too large"));
        }
        replace_config(path, &bytes)
    };
    write().map_err(|e| format!("Could not save the app list: {e}"))
}

pub(crate) fn replace_config(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(folder)?;
    let (temp, mut file) = (0..16)
        .find_map(|attempt| {
            let temp = folder.join(format!(
                ".obtainium.config.{}.{}.tmp",
                std::process::id(),
                attempt
            ));
            let f = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temp)
                .ok()?;
            Some((temp, f))
        })
        .ok_or_else(|| std::io::Error::other("Could not reserve a temporary configuration file"))?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}
