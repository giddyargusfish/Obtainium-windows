use obtainium_windows::{
    Forge, Repo,
    compat::{Architecture, Device, Fit, classify},
    krita::{DOWNLOADS, decode, file_evidence},
    release_options::ReleaseOptions,
};

const EXE: &str = "krita-x64-5.3.5-setup.exe";
const BASE: &str = "https://download.kde.org/stable/krita/5.3.5/";
const PATH: &str = "/stable/krita/5.3.5/krita-x64-5.3.5-setup.exe";
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn page() -> String {
    format!(
        "<span class=download-hero-content><h1>Download Krita 5.3.5</h1><p>Released on: Wednesday, 25 November 2026 | Release Notes</p></span><a class=downloadable href={BASE}{EXE}>Installer</a><a href={BASE}krita-x64-5.3.5.zip class=downloadable>Portable</a><li>Operating System : Windows 8.1 or higher / macOS 10.15 / Linux</li>"
    )
}
fn feed() -> String {
    format!(
        "<rss xmlns:atom=\"http://www.w3.org/2005/Atom\"><channel><atom:link rel=\"self\"/><title>Krita</title><link>https://apps.kde.org/krita/</link><item><title>Release 5.3.5 of Krita</title><link>https://apps.kde.org/krita/#5.3.5</link><guid>https://apps.kde.org/krita/#5.3.5</guid><description><div><a href=\"{BASE}{EXE}\">Windows</a><a href=\"https://download.kde.org/stable/krita/6.0.5/krita-x64-6.0.5-setup.exe\">Experimental</a><a href=\"{BASE}krita-x64-5.3.5-dbg.zip\">Symbols</a></div></description></item></channel></rss>"
    )
}

#[test]
fn canonical_krita_profile_accepts_only_the_named_publisher_routes() {
    let repo = Repo::parse(DOWNLOADS).unwrap();
    assert_eq!(repo.forge(), Forge::Krita);
    assert_eq!(repo.key(), DOWNLOADS);
    for alias in [
        "https://apps.kde.org/krita/",
        "apps.kde.org/krita/index.xml",
        "https://download.kde.org/stable/krita/",
    ] {
        assert_eq!(Repo::parse(alias).unwrap(), repo);
    }
    for other in [
        "https://apps.kde.org/other/",
        "https://apps.kde.org/krita/#5.3.5",
        "https://krita.org/en/download/?redirect=wrong",
        "http://krita.org/en/download/",
        BASE,
    ] {
        assert!(Repo::parse(other).is_err());
    }
}

#[test]
fn tracks_explicitly_agreed_stable_x64_not_experimental_or_a_store() {
    let release = decode(
        page().as_bytes(),
        feed().as_bytes(),
        &ReleaseOptions::default(),
    )
    .unwrap();
    assert_eq!(release.tag, "5.3.5");
    assert_eq!(release.published, "2026-11-25");
    assert_eq!(release.assets.len(), 1);
    let asset = &release.assets[0];
    assert_eq!(asset.name, EXE);
    assert_eq!(asset.url.as_str(), DOWNLOADS);
    assert!(release.notes.contains("Windows 8.1"));
    let opts = ReleaseOptions {
        include_zip: true,
        include_prereleases: true,
        ..Default::default()
    };
    let release = decode(page().as_bytes(), feed().as_bytes(), &opts).unwrap();
    assert_eq!(release.assets.len(), 2);
    assert!(release.assets[1].name.ends_with("5.3.5.zip"));
    for bad in [
        feed().replace("Release 5.3.5 of Krita", "Release 6.0.5 of Krita"),
        feed().replace(
            BASE,
            "https://download.kde.org.evil.invalid/stable/krita/5.3.5/",
        ),
        feed().replace("<guid>https://apps.kde.org/krita/#5.3.5</guid>", ""),
        feed().replace(
            "</channel>",
            &format!(
                "{}</channel>",
                feed()
                    .split_once("<item>")
                    .unwrap()
                    .1
                    .split_once("</item>")
                    .map(|(item, _)| format!("<item>{item}</item>"))
                    .unwrap()
            ),
        ),
    ] {
        assert!(decode(page().as_bytes(), bad.as_bytes(), &opts).is_err());
    }
    assert!(
        decode(
            page()
                .replace(EXE, "krita-x64-5.3.5.1-setup.exe")
                .as_bytes(),
            feed().as_bytes(),
            &opts
        )
        .is_err()
    );
}

#[test]
fn exact_kde_size_and_two_digest_records_are_only_review_metadata() {
    let record = format!("{HASH}  {EXE}\n");
    let html = format!(
        "<title>Mirrorlist {PATH}</title><div>The file <b>{PATH}</b> has a size of 158.0 MB (165679320 bytes) and was last modified on Wed</div><tr><td><a href=\"{PATH}.sha256\">SHA256</a></td><td style=\"font-family: monospace; word-break: break-all;\">{HASH}</td></tr>"
    );
    let mut release = decode(
        page().as_bytes(),
        feed().as_bytes(),
        &ReleaseOptions::default(),
    )
    .unwrap();
    let asset = &mut release.assets[0];
    let (size, sha) = file_evidence("5.3.5", EXE, record.as_bytes(), html.as_bytes()).unwrap();
    assert_eq!(size, 165679320);
    asset.size = size;
    asset.sha256 = Some(sha);
    assert!(!asset.has_verification());
    assert_eq!(
        classify(
            asset,
            &Device {
                host: Some(Architecture::X64),
                ..Default::default()
            }
        ),
        Fit::Unknown
    );
    for bad in [
        html.replace("165679320 bytes", "158 MB"),
        html.replace("165679320", "2147483649"),
        html.replace(PATH, "/stable/krita/5.3.4/wrong.exe"),
        html.replace(HASH, &"0".repeat(64)),
        html.repeat(2),
    ] {
        assert!(file_evidence("5.3.5", EXE, record.as_bytes(), bad.as_bytes()).is_none());
    }
    assert!(
        file_evidence(
            "5.3.5",
            EXE,
            record.replace(EXE, "something.exe").as_bytes(),
            html.as_bytes()
        )
        .is_none()
    );
}

#[test]
#[ignore = "requests only live Krita/KDE HTML, RSS and text checksums; never installer or archive bytes"]
fn live_krita_publisher_agrees_with_kde_windows_release_and_file_metadata() {
    let for_krita = Repo::parse(DOWNLOADS).unwrap();
    let checked = obtainium_windows::source_policy::latest_checked(
        &for_krita,
        &ReleaseOptions {
            include_zip: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(checked.license.as_ref().unwrap().id, "GPL-3.0-only");
    assert_eq!(checked.assets.len(), 2);
    assert!(checked.assets.iter().all(|a| a.url.as_str() == DOWNLOADS
        && a.size > 0
        && a.sha256.is_some()
        && !a.has_verification()));
    eprintln!(
        "Krita {}: {} Windows rows with KDE package metadata; no binary requested",
        checked.tag,
        checked.assets.len()
    );
}
