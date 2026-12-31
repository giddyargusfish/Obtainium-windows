use obtainium_windows::{Forge, Repo, publishers::decode_gimp, release_options::ReleaseOptions};
use serde_json::json;

const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[test]
fn gimp_urls_are_exact_and_canonical() {
    let repo = Repo::parse("https://gimp.org").unwrap();
    assert_eq!(repo.forge(), Forge::Gimp);
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    assert_eq!(
        Repo::parse("www.gimp.org/gimp_versions.json").unwrap(),
        repo
    );
    assert!(Repo::parse("https://www.gimp.org/downloads/?source=other").is_err());
    assert!(Repo::parse("https://gimp.org.invalid/downloads/").is_err());
    assert!(Repo::parse("https://not-gimp.example/downloads/").is_err());
}

#[test]
fn gimp_uses_exact_official_windows_payload_without_enabling_handoff() {
    let package = json!({"filename":"gimp-3.2.8-setup.exe","build-id":"org.gimp.GIMP_official","sha256":SHA,"min-support":"Windows 10 1903","url":"https://wrong.example/payload.exe","args":"--silent"});
    let feed = json!({"STABLE":[
        {"version":"3.2.8","date":"2026-11-02","windows":[package, {"filename":"unexpected-x64.exe"}]},
        {"version":"3.2.6","date":"2026-09-10"},
        {"version":"2.8.12","date":null,"windows":null},
        {"version":"2.8.10","windows":[{"filename":"gimp-2.8.10-setup.exe","md5":"old"}]}
    ],"DEVELOPMENT":[{"version":"3.4.0-RC1","date":"2026-12-02"}],"NIGHTLY":[{"version":"3.4.0-RC2","date":"2026-12-05"}]});
    let actual = decode_gimp(feed.to_string().as_bytes(), &ReleaseOptions::default()).unwrap();
    assert_eq!(actual.tag, "3.2.8");
    assert_eq!(actual.assets.len(), 1);
    let asset = &actual.assets[0];
    assert_eq!(
        asset.url.as_str(),
        "https://download.gimp.org/gimp/v3.2/windows/gimp-3.2.8-setup.exe"
    );
    assert!(asset.sha256.is_some());
    assert!(!asset.has_verification());
    assert!(actual.notes.contains("Windows 10 1903"));
    assert!(!actual.notes.contains("silent"));
    let opts = ReleaseOptions {
        include_prereleases: true,
        ..Default::default()
    };
    let actual = decode_gimp(feed.to_string().as_bytes(), &opts).unwrap();
    assert_eq!(actual.tag, "3.4.0-RC1");
}

#[test]
fn gimp_rejects_malformed_version_and_ambiguous_or_unofficial_windows_packages() {
    let one =
        json!({"filename":"gimp-3.2.8-setup.exe","build-id":"org.gimp.GIMP_official","sha256":SHA});
    let two = json!({"filename":"gimp-3.2.7-setup.exe","build-id":"org.gimp.SomeOtherEdition","sha256":SHA});
    let feed = json!({"STABLE":[
        {"version":"3.2.9/../../bad","date":"2026-11-03"},
        {"version":"3.2.8","date":"2026-11-02","windows":[one,one]},
        {"version":"3.2.7","date":"2026-11-01","windows":[two]}
    ]});
    let actual = decode_gimp(feed.to_string().as_bytes(), &ReleaseOptions::default()).unwrap();
    assert_eq!(actual.tag, "3.2.8");
    assert!(actual.assets.is_empty());
    let opts = ReleaseOptions {
        release_filter: "3\\.2\\.7".into(),
        ..Default::default()
    };
    assert!(
        decode_gimp(feed.to_string().as_bytes(), &opts)
            .unwrap()
            .assets
            .is_empty()
    );
}

#[test]
#[ignore = "fetches the official publisher release JSON, not installer contents"]
fn live_gimp_official_feed() {
    let repo = Repo::parse("https://www.gimp.org/downloads/").unwrap();
    let release = obtainium_windows::latest(&repo).unwrap();
    assert!(
        release
            .assets
            .iter()
            .any(|a| a.url.domain() == Some("download.gimp.org")
                && a.sha256.is_some()
                && !a.has_verification())
    );
    eprintln!(
        "GIMP {}: {} official Windows candidate(s); no payload requested",
        release.tag,
        release.assets.len()
    );
}

#[test]
fn vlc_canonicalizes_exact_publisher_urls() {
    let repo = Repo::parse("https://www.videolan.org/vlc/download-windows.html").unwrap();
    assert_eq!(repo.forge(), Forge::Vlc);
    assert_eq!(Repo::parse(&repo.key()).unwrap(), repo);
    assert_eq!(
        Repo::parse("https://update.videolan.org/vlc/status-win-arm64").unwrap(),
        repo
    );
    for rejected in [
        "http://update.videolan.org/vlc/status-win-x64",
        "https://update.videolan.org/vlc/status-win-x64?variant=other",
        "https://www.videolan.org/vlc/download-macosx.html",
        "https://update.videolan.org.example/vlc/status-win-x64",
    ] {
        assert!(Repo::parse(rejected).is_err());
    }
}

#[test]
fn vlc_binds_exact_windows_metadata_but_never_opens_the_legacy_download() {
    use obtainium_windows::publishers::{VLC_DOWNLOADS, decode_vlc};
    let record = |arch| {
        format!(
            "3.0.24\r\nhttp://get.videolan.org/vlc/3.0.24/{arch}/vlc-3.0.24-{arch}.exe\r\nPublisher notes"
        )
    };
    let status = [record("win32"), record("win64"), record("winarm64")];
    let right = format!("{SHA} *vlc-3.0.24-win64.exe\n");
    let right_later = format!("{SHA}  vlc-3.0.24-winarm64.exe\n");
    let wrong = format!("{SHA}  different.exe\n");
    let result = decode_vlc(
        [
            (status[0].as_bytes(), Some(wrong.as_bytes())),
            (status[1].as_bytes(), Some(right.as_bytes())),
            (status[2].as_bytes(), Some(right_later.as_bytes())),
        ],
        &ReleaseOptions::default(),
    )
    .unwrap();
    assert_eq!(result.tag, "3.0.24");
    assert!(result.published.is_empty());
    assert_eq!(result.assets.len(), 3);
    assert!(result.assets[0].sha256.is_none());
    assert!(
        result.assets[1..]
            .iter()
            .all(|asset| asset.sha256.is_some())
    );
    assert!(
        result
            .assets
            .iter()
            .all(|asset| asset.url.as_str() == VLC_DOWNLOADS && !asset.has_verification())
    );
    assert!(result.notes.contains("Publisher notes"));
    let wrong_status = status[2].replace("get.videolan.org", "wrong.example");
    let split_version = status[2].replace("3.0.24", "3.0.25");
    for invalid in [
        wrong_status,
        split_version,
        String::from("../../bad\nhttp://wrong.example"),
    ] {
        assert!(
            decode_vlc(
                [
                    (status[0].as_bytes(), None),
                    (status[1].as_bytes(), None),
                    (invalid.as_bytes(), None)
                ],
                &ReleaseOptions::default()
            )
            .is_err()
        );
    }
}

#[test]
fn vlc_directory_matches_exact_version_name_architecture_and_size_without_handoff() {
    use obtainium_windows::{
        compat::{Architecture, Device, Fit, classify},
        publishers::{VLC_DOWNLOADS, VlcMetadata, decode_vlc_with_index},
    };
    let tag = "3.0.24";
    let record = |arch| {
        format!("{tag}\nhttp://get.videolan.org/vlc/{tag}/{arch}/vlc-{tag}-{arch}.exe\nNotes")
    };
    let record32 = record("win32");
    let record64 = record("win64");
    let record_arm = record("winarm64");
    let path = format!("/pub/videolan/vlc/{tag}/win64/");
    let file = |ext| format!("vlc-{tag}-win64.{ext}");
    let line = |name: &str, length: &str| {
        format!("<a href=\"{name}\">{name}</a> 21-Sep-2026 17:04 {length}\n")
    };
    let html = |path: &str, rows: &str| format!("<h1>Index of {path}</h1><pre>\n{rows}</pre>");
    let valid = [
        line(&file("exe"), "46269360"),
        line(&file("msi"), "63389696"),
        line(&file("zip"), "82765861"),
        line(&file("7z"), "39384682"),
    ]
    .concat();
    let digest = format!("{SHA} *{}\n", file("exe"));
    let decode = |listing: &str, include_zip| {
        decode_vlc_with_index(
            [
                VlcMetadata {
                    status: record32.as_bytes(),
                    exe_digest: None,
                    directory: None,
                },
                VlcMetadata {
                    status: record64.as_bytes(),
                    exe_digest: Some(digest.as_bytes()),
                    directory: Some(listing.as_bytes()),
                },
                VlcMetadata {
                    status: record_arm.as_bytes(),
                    exe_digest: None,
                    directory: None,
                },
            ],
            &ReleaseOptions {
                include_zip,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let vanilla = decode(&html(&path, &valid), false);
    assert_eq!(vanilla.assets.len(), 4);
    let variants = decode(&html(&path, &valid), true);
    assert_eq!(variants.assets.len(), 6);
    assert!(
        variants
            .assets
            .iter()
            .filter(|asset| asset.name.ends_with(".7z") || asset.name.ends_with(".zip"))
            .all(|asset| classify(asset, &Device::default()) == Fit::Manual)
    );
    let asset = variants
        .assets
        .iter()
        .find(|a| a.name == file("exe"))
        .unwrap();
    assert!(asset.sha256.is_some());
    assert_eq!(asset.size, 46269360);
    assert_eq!(asset.url.as_str(), VLC_DOWNLOADS);
    assert!(!asset.has_verification());
    let device = Device {
        host: Some(Architecture::X64),
        ..Default::default()
    };
    assert!(
        !variants
            .assets
            .iter()
            .any(|asset| matches!(classify(asset, &device), Fit::Native | Fit::Emulated))
    );
    for listing in [
        html(&path.replace("win64", "winarm64"), &valid),
        html(&path, &line(&file("exe"), "44M")),
        html(&path, &line(&file("exe"), "2147483649")),
        html(&path, &line(&file("exe"), "10").repeat(2)),
        html(
            &path,
            &line(&file("exe"), "10").replace("href=\"", "href=\"https://wrong.example/"),
        ),
    ] {
        let closed = decode(&listing, true);
        assert_eq!(closed.assets.len(), 3);
        assert!(
            closed
                .assets
                .iter()
                .all(|asset| asset.size == 0 && !asset.has_verification())
        );
    }
}

#[test]
#[ignore = "fetches official VLC Windows metadata, directory listings and SHA-256 sidecars only"]
fn live_vlc_windows_status_and_sidecars() {
    let repo = Repo::parse("https://www.videolan.org/vlc/download-windows.html").unwrap();
    let release =
        obtainium_windows::source_policy::latest_checked(&repo, &ReleaseOptions::default())
            .unwrap();
    assert_eq!(release.license.as_ref().unwrap().id, "GPL-2.0-or-later");
    assert_eq!(release.assets.len(), 6);
    for kind in [".exe", ".msi"] {
        let selected: Vec<_> = release
            .assets
            .iter()
            .filter(|a| a.name.ends_with(kind))
            .collect();
        assert_eq!(selected.len(), 3);
        assert!(selected.iter().all(|asset| asset.size > 0
            && asset.sha256.is_some() == (kind == ".exe")
            && !asset.has_verification()));
    }
    eprintln!(
        "VLC {}: three EXE sidecars, six exact file sizes; no package requested",
        release.tag
    );
}
