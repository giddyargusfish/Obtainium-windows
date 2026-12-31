//! First-party Krita stable Windows metadata. This does not download, stream,
//! or follow redirects to a package. The app only opens Krita's review page.
use crate::{
    Asset, Release, download, forges,
    release_options::{ReleaseOptions, choose_release},
    request,
};
use scraper::{Html, Selector};
use url::Url;

pub const DOWNLOADS: &str = "https://krita.org/en/download/";
pub const KDE_PAGE: &str = "https://apps.kde.org/krita/";
const FEED: &str = "https://apps.kde.org/krita/index.xml";
const FILE_HOST: &str = "https://download.kde.org";

pub fn source_url(url: &Url) -> bool {
    match url.host_str() {
        Some("krita.org" | "www.krita.org") => {
            matches!(url.path(), "/en/download" | "/en/download/")
        }
        Some("apps.kde.org") => matches!(url.path(), "/krita/" | "/krita/index.xml"),
        Some("download.kde.org") => url.path() == "/stable/krita/",
        _ => false,
    }
}

fn version(value: &str) -> bool {
    let parts: Vec<_> = value.split('.').collect();
    (3..=4).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok()
                && (p.len() == 1 || !p.starts_with('0'))
        })
}

fn date(value: &str) -> Option<String> {
    let (_, rest) = value
        .trim()
        .strip_prefix("Released on: ")?
        .split_once(", ")?;
    let mut pieces = rest.split_whitespace();
    let day = pieces.next()?.parse::<u32>().ok()?;
    let month = match pieces.next()? {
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
    let year = pieces.next()?.parse::<u32>().ok()?;
    let month_days = match month {
        2 if year.is_multiple_of(400) || year.is_multiple_of(4) && !year.is_multiple_of(100) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    ((2000..=2100).contains(&year) && (1..=month_days).contains(&day))
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

fn path(tag: &str, filename: &str) -> String {
    format!("/stable/krita/{tag}/{filename}")
}

fn child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    let mut matching = node
        .children()
        .filter(|n| n.has_tag_name(name) && n.tag_name().namespace().is_none());
    let exact = matching.next()?;
    matching.next().is_none().then_some(exact)
}

pub fn decode(page: &[u8], feed: &[u8], options: &ReleaseOptions) -> Result<Release, String> {
    let invalid = || {
        "Krita's download page and KDE release feed did not agree on the exact stable Windows release.".to_owned()
    };
    let page = Html::parse_document(std::str::from_utf8(page).map_err(|_| invalid())?);
    let select = |rule| Selector::parse(rule).map_err(|_| invalid());
    let hero = select(".download-hero-content h1")?;
    let mut title = page.select(&hero).map(|el| el.text().collect::<String>());
    let heading = title.next().ok_or_else(invalid)?;
    let tag = heading
        .trim()
        .strip_prefix("Download Krita ")
        .filter(|s| version(s))
        .ok_or_else(invalid)?;
    if title.next().is_some() {
        return Err(invalid());
    }
    let feed = roxmltree::Document::parse(std::str::from_utf8(feed).map_err(|_| invalid())?)
        .map_err(|_| invalid())?;
    let root = feed.root_element();
    let channel = child(root, "channel").ok_or_else(invalid)?;
    if !root.has_tag_name("rss")
        || child(channel, "title").and_then(|n| n.text()) != Some("Krita")
        || child(channel, "link").and_then(|n| n.text()) != Some(KDE_PAGE)
    {
        return Err(invalid());
    }
    let title = format!("Release {tag} of Krita");
    let anchor = format!("{KDE_PAGE}#{tag}");
    let mut exact = channel.children().filter(|n| {
        n.has_tag_name("item") && child(*n, "title").and_then(|n| n.text()) == Some(&title)
    });
    let item = exact.next().ok_or_else(invalid)?;
    if exact.next().is_some()
        || !(child(item, "link").and_then(|n| n.text()) == Some(&anchor)
            && child(item, "guid").and_then(|n| n.text()) == Some(&anchor))
    {
        return Err(invalid());
    }
    let description = child(item, "description").ok_or_else(invalid)?;
    let exe = format!("krita-x64-{tag}-setup.exe");
    let exact_exe = format!("{FILE_HOST}{}", path(tag, &exe));
    let links = select("a.downloadable[href]")?;
    let page_has = |target: &str| {
        page.select(&links)
            .any(|n| n.value().attr("href") == Some(target))
    };
    if !page_has(&exact_exe)
        || !description
            .descendants()
            .any(|n| n.has_tag_name("a") && n.attribute("href") == Some(&exact_exe))
    {
        return Err(invalid());
    }
    let review = Url::parse(DOWNLOADS).map_err(|_| invalid())?;
    let mut assets = vec![Asset {
        name: exe,
        url: review.clone(),
        size: 0,
        sha256: None,
    }];
    let zip = format!("krita-x64-{tag}.zip");
    if options.include_zip && page_has(&format!("{FILE_HOST}{}", path(tag, &zip))) {
        assets.push(Asset {
            name: zip,
            url: review,
            size: 0,
            sha256: None,
        });
    }
    let published = page
        .select(&select(".download-hero-content p")?)
        .find_map(|n| date(&n.text().collect::<String>()))
        .unwrap_or_default();
    let requirements = page.select(&select("li")?).map(|n| n.text().collect::<String>())
        .find(|text| text.trim_start().starts_with("Operating System") && text.contains("Windows 8.1 or higher"))
        .map_or("Check the Windows requirements on Krita's official page.", |_| "Krita's current page lists Windows 8.1 or newer for the direct download. Verify your graphics and system requirements on that page.");
    choose_release(
        [(
            title,
            Release {
                tag: tag.into(),
                published,
                assets,
                notes: format!(
                    "Stable Krita Windows x64 release confirmed by Krita and KDE. {requirements}\n\nThis profile checks the advertised stable release only. Experimental builds, nightlies, release history, and store editions are not tracked. Publisher review only. No installer or mirror will be opened by Obtainium."
                ),
            },
        )],
        options,
    )
}

/// Use only one exact file sentence in KDE's file-specific metadata page. A
/// rounded or contradictory size is not eligible. Never read any mirror links.
fn mirror_size(html: &[u8], exact: &str) -> Option<u64> {
    let text = std::str::from_utf8(html).ok()?;
    if !text.contains(&format!("<title>Mirrorlist {exact}</title>")) {
        return None;
    }
    let marker = format!("The file <b>{exact}</b> has a size of ");
    let mut reports = text.match_indices(&marker);
    let (_, after) = text.split_once(&marker)?;
    reports.next()?;
    if reports.next().is_some() {
        return None;
    }
    let human = after.split_once(" bytes) and was last modified")?.0;
    let (_, count) = human.rsplit_once('(')?;
    if !count.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    count
        .parse()
        .ok()
        .filter(|n| *n > 0 && *n <= download::MAX_BYTES)
}

pub fn file_evidence(
    tag: &str,
    name: &str,
    sidecar: &[u8],
    metadata: &[u8],
) -> Option<(u64, [u8; 32])> {
    if !version(tag)
        || ![
            format!("krita-x64-{tag}-setup.exe"),
            format!("krita-x64-{tag}.zip"),
        ]
        .iter()
        .any(|f| f == name)
    {
        return None;
    }
    let mut fields = std::str::from_utf8(sidecar).ok()?.split_ascii_whitespace();
    let sha = download::parse_sha256(&format!("sha256:{}", fields.next()?))?;
    let listed = fields.next()?;
    if listed.strip_prefix('*').unwrap_or(listed) != name || fields.next().is_some() {
        return None;
    }
    let exact = path(tag, name);
    let reference = format!(
        "<a href=\"{exact}.sha256\">SHA256</a></td><td style=\"font-family: monospace; word-break: break-all;\">"
    );
    let raw = std::str::from_utf8(metadata).ok()?;
    let (_, value) = raw.split_once(&reference)?;
    let (digest, _) = value.split_once("</td>")?;
    if download::parse_sha256(&format!("sha256:{digest}"))? != sha
        || raw.matches(&reference).count() != 1
    {
        return None;
    }
    Some((mirror_size(metadata, &exact)?, sha))
}

pub fn latest(options: &ReleaseOptions) -> Result<Release, String> {
    let (page, feed) = std::thread::scope(|scope| {
        let project = scope.spawn(|| request(DOWNLOADS, "Krita", "text/html"));
        let feed = request(FEED, "KDE Krita", "application/rss+xml");
        (
            project
                .join()
                .map_err(|_| "Krita's metadata worker stopped unexpectedly.")
                .and_then(|r| r.map_err(|_| "Could not read Krita's download page.")),
            feed,
        )
    });
    let mut release = decode(&page?, &feed?, options)?;
    for asset in &mut release.assets {
        let base = format!("{FILE_HOST}{}", path(&release.tag, &asset.name));
        let checks = std::thread::scope(|scope| {
            let size =
                scope.spawn(|| request(&format!("{base}.mirrorlist"), "KDE Krita", "text/html"));
            let sidecar = request(&format!("{base}.sha256"), "KDE Krita", "text/plain").ok()?;
            let metadata = size.join().ok()?.ok()?;
            file_evidence(&release.tag, &asset.name, &sidecar, &metadata)
        });
        if let Some((size, sha)) = checks {
            asset.size = size;
            asset.sha256 = Some(sha);
        }
    }
    release.notes = forges::clean_notes(&release.notes);
    Ok(release)
}
