//! Publisher-specific release profiles for upstream open-source projects.
use crate::download::parse_sha256;
use crate::release_options::{ReleaseOptions, choose_release};
use crate::{Asset, Release, request_json};
use serde::Deserialize;
use url::Url;

pub const GIMP_DOWNLOADS: &str = "https://www.gimp.org/downloads/";
const GIMP_FEED: &str = "https://www.gimp.org/gimp_versions.json";

#[derive(Deserialize)]
struct GimpFeed {
    #[serde(rename = "STABLE")]
    stable: Vec<GimpRelease>,
    #[serde(rename = "DEVELOPMENT", default)]
    development: Vec<GimpRelease>,
}

#[derive(Deserialize)]
struct GimpRelease {
    version: String,
    date: Option<String>,
    windows: Option<Vec<GimpPackage>>,
}

#[derive(Deserialize)]
struct GimpPackage {
    filename: String,
    sha256: Option<String>,
    #[serde(rename = "build-id")]
    build_id: Option<String>,
    #[serde(rename = "min-support")]
    min_support: Option<String>,
}

fn series(version: &str) -> Option<(&str, &str)> {
    if version.len() > 45 || !crate::forges::valid_tag(version) {
        return None;
    }
    let core = version.split_once('-').map_or(version, |(v, _)| v);
    let mut numbers = core.split('.');
    let major = numbers.next()?;
    let minor = numbers.next()?;
    let patch = numbers.next()?;
    if numbers.next().is_some()
        || ![major, minor, patch]
            .iter()
            .all(|n| n.parse::<u16>().is_ok() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((major, minor))
}

fn date_ok(date: &str) -> bool {
    let b = date.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

pub fn decode_gimp(bytes: &[u8], options: &ReleaseOptions) -> Result<Release, String> {
    let feed: GimpFeed =
        serde_json::from_slice(bytes).map_err(|_| "GIMP returned an unexpected release feed.")?;
    let development = if options.include_prereleases {
        feed.development
    } else {
        Vec::new()
    };
    let mut releases = Vec::new();
    for (raw, prerelease) in feed
        .stable
        .into_iter()
        .map(|item| (item, false))
        .chain(development.into_iter().map(|item| (item, true)))
    {
        let Some((major, minor)) = series(&raw.version) else {
            continue;
        };
        let Some(date) = raw.date.filter(|date| date_ok(date)) else {
            continue;
        };
        if !prerelease && raw.version.contains('-') {
            continue;
        }
        let wanted = format!("gimp-{}-setup.exe", raw.version);
        let mut matching = raw
            .windows
            .into_iter()
            .flatten()
            .filter(|p| p.filename == wanted);
        let mut assets = Vec::new();
        let mut notes = String::from(
            "GNU GPL project. Publisher review only; exact size and Windows installer compatibility are not verified by this adapter.",
        );
        if let Some(package) = matching.next().filter(|_| matching.next().is_none())
            && package.build_id.as_deref() == Some("org.gimp.GIMP_official")
        {
            let url = Url::parse(&format!(
                "https://download.gimp.org/gimp/v{major}.{minor}/windows/{wanted}"
            ))
            .map_err(|_| "GIMP returned an invalid package reference.")?;
            let digest = package
                .sha256
                .as_deref()
                .and_then(|sha| parse_sha256(&format!("sha256:{sha}")));
            if let Some(min) = package
                .min_support
                .filter(|s| !s.is_empty() && s.len() <= 100 && !s.chars().any(char::is_control))
            {
                notes.push_str(&format!("\nPublisher minimum: {min}."));
            }
            assets.push(Asset {
                name: wanted,
                url,
                size: 0,
                sha256: digest,
            });
        }
        releases.push((
            format!("GIMP {}", raw.version),
            Release {
                tag: raw.version,
                published: date,
                assets,
                notes,
            },
        ));
    }
    releases.sort_by(|a, b| b.1.published.cmp(&a.1.published));
    choose_release(releases, options)
}

pub fn gimp_latest(options: &ReleaseOptions) -> Result<Release, String> {
    decode_gimp(&request_json(GIMP_FEED, "GIMP")?, options)
}

pub const VLC_DOWNLOADS: &str = "https://www.videolan.org/vlc/download-windows.html";
const VLC_FEEDS: [(&str, &str); 3] = [
    ("status-win-x86", "win32"),
    ("status-win-x64", "win64"),
    ("status-win-arm64", "winarm64"),
];

pub(crate) fn vlc_source_url(url: &Url) -> bool {
    match url.host_str() {
        Some("videolan.org" | "www.videolan.org") => matches!(
            url.path(),
            "/vlc" | "/vlc/" | "/vlc/download-windows.html" | "/vlc/download-windows.php"
        ),
        Some("update.videolan.org") => url
            .path()
            .strip_prefix("/vlc/")
            .is_some_and(|path| VLC_FEEDS.into_iter().any(|(name, _)| path == name)),
        _ => false,
    }
}

// The publisher status file has a version, a legacy download URL, then notes.
// The legacy URL is checked as metadata only, never used to open or fetch a package.
fn vlc_status(bytes: &[u8], label: &str) -> Result<(String, String, String), String> {
    let bad = || "VideoLAN returned an unexpected Windows update record.".to_owned();
    let text = std::str::from_utf8(bytes).map_err(|_| bad())?;
    let mut lines = text.lines();
    let version = lines.next().ok_or_else(bad)?;
    if series(version).is_none() || !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(bad());
    }
    let name = format!("vlc-{version}-{label}.exe");
    let path = format!("/{version}/{label}/{name}");
    let legacy = lines.next().ok_or_else(bad)?;
    if ["http", "https"]
        .into_iter()
        .all(|scheme| legacy != format!("{scheme}://get.videolan.org/vlc{path}"))
    {
        return Err(bad());
    }
    Ok((
        version.into(),
        name,
        crate::forges::clean_notes(&lines.collect::<Vec<_>>().join("\n")),
    ))
}

fn vlc_digest(bytes: &[u8], filename: &str) -> Option<[u8; 32]> {
    let mut fields = std::str::from_utf8(bytes).ok()?.split_ascii_whitespace();
    let sha = fields.next()?;
    let listed = fields.next()?;
    if listed.strip_prefix('*').unwrap_or(listed) == filename && fields.next().is_none() {
        parse_sha256(&format!("sha256:{sha}"))
    } else {
        None
    }
}

const VLC_ARCHIVES: [&str; 2] = ["zip", "7z"];
const VLC_PUBLISHER_ORIGIN: &str = "https://downloads.videolan.org";

#[derive(Clone, Copy)]
pub struct VlcMetadata<'a> {
    pub status: &'a [u8],
    pub exe_digest: Option<&'a [u8]>,
    pub directory: Option<&'a [u8]>,
}

// A size counts only when it is an unambiguous integer on an exact local
// file row of this exact version/architecture directory. Never use its href
// as a navigation target. Unknown index formats leave size unknown.
fn vlc_index_size(bytes: &[u8], directory: &str, filename: &str) -> Option<u64> {
    let html = std::str::from_utf8(bytes).ok()?;
    if !html.contains(&format!("<h1>Index of {directory}</h1>")) {
        return None;
    }
    let listing = html.split_once("<pre>")?.1.split_once("</pre>")?.0;
    let anchor = format!("<a href=\"{filename}\">{filename}</a>");
    let mut rows = listing
        .lines()
        .filter(|line| line.trim_start().starts_with(&anchor));
    let row = rows.next()?.trim_start().strip_prefix(&anchor)?;
    if rows.next().is_some() {
        return None;
    }
    let mut fields = row.split_ascii_whitespace();
    let date = fields.next()?;
    let time = fields.next()?;
    let size = fields.next()?;
    if !date.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || !time.bytes().all(|b| b.is_ascii_digit() || b == b':')
        || !size.bytes().all(|b| b.is_ascii_digit())
        || fields.next().is_some()
    {
        return None;
    }
    size.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && *n <= crate::download::MAX_BYTES)
}

pub fn decode_vlc(
    status: [(&[u8], Option<&[u8]>); 3],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    decode_vlc_with_index(
        status.map(|(status, exe_digest)| VlcMetadata {
            status,
            exe_digest,
            directory: None,
        }),
        options,
    )
}

pub fn decode_vlc_with_index(
    status: [VlcMetadata<'_>; 3],
    options: &ReleaseOptions,
) -> Result<Release, String> {
    let mut version = None;
    let mut notes = None;
    let mut assets = Vec::new();
    let review = Url::parse(VLC_DOWNLOADS).map_err(|_| "Invalid VideoLAN page URL.")?;
    for (record, (_, label)) in status.into_iter().zip(VLC_FEEDS) {
        let (tag, name, entry_notes) = vlc_status(record.status, label)?;
        if version.as_ref().is_some_and(|earlier| earlier != &tag) {
            return Err("VideoLAN currently lists different release versions for Windows architectures. Open its official page to check the right version for your PC.".into());
        }
        let directory = format!("/pub/videolan/vlc/{tag}/{label}/");
        let local_size = |name: &str| {
            record
                .directory
                .and_then(|index| vlc_index_size(index, &directory, name))
        };
        if label == "win64" {
            notes = Some(entry_notes);
        }
        assets.push(Asset {
            sha256: record.exe_digest.and_then(|bytes| vlc_digest(bytes, &name)),
            size: local_size(&name).unwrap_or(0),
            name,
            url: review.clone(),
        });
        for ext in ["msi"]
            .into_iter()
            .chain(VLC_ARCHIVES.into_iter().filter(|_| options.include_zip))
        {
            let name = format!("vlc-{tag}-{label}.{ext}");
            if let Some(size) = local_size(&name) {
                assets.push(Asset {
                    name,
                    size,
                    sha256: None,
                    url: review.clone(),
                });
            }
        }
        version = Some(tag);
    }
    let tag = version.ok_or("VideoLAN did not report a stable Windows version.")?;
    choose_release(
        [(
            format!("VLC {tag}"),
            Release {
                tag,
                published: String::new(),
                assets,
                notes: format!(
                    "VideoLAN stable Windows release. Listed sizes are from exact version and architecture directories. Installer EXE checksum sidecars are checked by filename when available; MSI and archive rows are directory metadata only. Obtainium opens the official review page, never an installer or mirror.\n\n{}",
                    notes.unwrap_or_default()
                ),
            },
        )],
        options,
    )
}

pub fn vlc_latest(options: &ReleaseOptions) -> Result<Release, String> {
    let fetch = |(feed, label)| {
        let body = crate::request(
            &format!("https://update.videolan.org/vlc/{feed}"),
            "VideoLAN",
            "text/plain",
        )?;
        let (version, name, _) = vlc_status(&body, label)?;
        let sidecar = crate::request(
            &format!("https://downloads.videolan.org/videolan/vlc/{version}/{label}/{name}.sha256"),
            "VideoLAN",
            "text/plain",
        )
        .ok();
        let directory = crate::request(
            &format!("{VLC_PUBLISHER_ORIGIN}/pub/videolan/vlc/{version}/{label}/"),
            "VideoLAN",
            "text/html",
        )
        .ok();
        Ok::<_, String>((body, sidecar, directory))
    };
    let [x86, x64, arm64] = std::thread::scope(|scope| {
        VLC_FEEDS
            .map(|entry| scope.spawn(move || fetch(entry)))
            .map(|worker| {
                worker
                    .join()
                    .map_err(|_| "VideoLAN metadata check stopped unexpectedly.".to_owned())
            })
    });
    let [x86, x64, arm64] = [x86??, x64??, arm64??];
    decode_vlc_with_index(
        [&x86, &x64, &arm64].map(|(status, sha, directory)| VlcMetadata {
            status: status.as_slice(),
            exe_digest: sha.as_deref(),
            directory: directory.as_deref(),
        }),
        options,
    )
}
