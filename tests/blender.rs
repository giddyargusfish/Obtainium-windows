use obtainium_windows::{
    Forge, Repo,
    blender::{DOWNLOADS, decode},
    release_options::ReleaseOptions,
};

const DOCS: &str = r#"<article><ul><li><a href="5.4/">Blender 5.4</a><em>(alpha)</em></li><li><strong><a href="5.3/">Blender 5.3</a></strong><em>(current stable release - November 10, 2026)</em></li><li><a href="5.2/">Blender 5.2 LTS</a><em>(supported)</em></li></ul></article>"#;
const PATCHES: &str = r##"<article><h1>Corrective Releases</h1><h2>Blender 5.3.2<a href="#planned">¶</a></h2><p>Planned, not published.</p><h2>Blender 5.3.1<a href="#released">¶</a></h2><p>Released on December 8th 2026, Blender 5.3.1 features 67 bug fixes:</p></article>"##;
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const X64: &str = "blender-5.3.1-windows-x64.msi";
const ARM: &str = "blender-5.3.1-windows-arm64.msi";
fn record(name: &str, size: u64) -> String {
    format!("<a href=\"{name}\">{name}</a> 08-Dec-2026 10:11 {size}\n")
}
fn evidence() -> (String, String) {
    let names = [
        X64,
        ARM,
        "blender-5.3.1-windows-x64.zip",
        "blender-5.3.1-windows-arm64.zip",
        "blender-5.3.1-windows-arm64.msix",
        "blender-5.3.2-windows-arm64.msi",
    ];
    let mut index = "<title>Index of /release/Blender5.3/</title>\n<pre>\n".to_owned();
    let mut checks = String::new();
    for (i, n) in names.iter().enumerate() {
        index.push_str(&record(n, 123456 + i as u64));
        checks.push_str(&format!("{HASH} {n}\n"));
    }
    (index, checks)
}

#[test]
fn official_routes_share_one_stable_identity_and_store_routes_are_not_accepted() {
    let project = Repo::parse(DOWNLOADS).unwrap();
    assert_eq!(project.forge(), Forge::Blender);
    assert_eq!(project.key(), DOWNLOADS);
    for alias in [
        "developer.blender.org/docs/release_notes/",
        "https://blender.org/download",
    ] {
        assert_eq!(Repo::parse(alias).unwrap(), project);
    }
    for unknown in [
        "https://blender.org/download/lts/",
        "https://www.blender.org/download/?store=1",
        "https://developer.blender.org/docs/release_notes/5.3/",
        "https://www.blender.org.evil.invalid/download/",
        "http://www.blender.org/download/",
        "https://download.blender.org/release/Blender5.3/",
    ] {
        assert!(Repo::parse(unknown).is_err());
    }
}

#[test]
fn cross_checks_stable_and_published_patch_with_exact_windows_flavors() {
    let (index, digest) = evidence();
    let opts = ReleaseOptions {
        include_zip: true,
        include_prereleases: true,
        ..Default::default()
    };
    let decode_with = |opts| {
        decode(
            DOCS.as_bytes(),
            PATCHES.as_bytes(),
            index.as_bytes(),
            digest.as_bytes(),
            opts,
        )
        .unwrap()
    };
    let release = decode_with(&opts);
    assert_eq!(release.tag, "5.3.1");
    assert_eq!(release.published, "2026-12-08");
    assert_eq!(release.assets.len(), 4);
    assert_eq!(release.assets[0].name, X64);
    assert_eq!(release.assets[1].name, ARM);
    assert!(
        release
            .assets
            .iter()
            .all(|asset| asset.url.as_str() == DOWNLOADS
                && !asset.has_verification()
                && asset.sha256.is_some())
    );
    assert_eq!(decode_with(&ReleaseOptions::default()).assets.len(), 2);
}

#[test]
fn conflicts_omissions_and_staged_builds_cannot_enable_packages() {
    let options = ReleaseOptions::default();
    let (index, digest) = evidence();
    let attempt = |doc: &str, patch: &str, dir: &str, sha: &str| {
        decode(
            doc.as_bytes(),
            patch.as_bytes(),
            dir.as_bytes(),
            sha.as_bytes(),
            &options,
        )
    };
    assert!(
        attempt(
            &DOCS.replace("href=\"5.3/\"", "href=\"https://ew.invalid/5.3/\""),
            PATCHES,
            &index,
            &digest
        )
        .is_err()
    );
    assert!(attempt(DOCS, &PATCHES.replace("8th", "8nd"), &index, &digest).is_err());
    assert!(
        attempt(
            DOCS,
            &PATCHES.replace("Released on", "Expected on"),
            &index,
            &digest
        )
        .is_err()
    );
    assert!(
        attempt(
            DOCS,
            PATCHES,
            &index.replace("Blender5.3/</title>", "Blender5.2/</title>"),
            &digest
        )
        .is_err()
    );
    assert!(
        attempt(
            DOCS,
            PATCHES,
            &index,
            &digest
                .replace(X64, "not-current.msi")
                .replace(ARM, "wrong-arch.msi")
        )
        .is_err()
    );
    let repeated = format!("{digest}{HASH} {X64}\n");
    let release = attempt(DOCS, PATCHES, &index, &repeated).unwrap();
    assert_eq!(
        release
            .assets
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>(),
        [ARM]
    );
}

#[test]
#[ignore = "live Blender public source docs, directory and SHA-256 text only"]
fn live_blender_stable_windows_publisher_metadata() {
    let project = Repo::parse(DOWNLOADS).unwrap();
    let opts = ReleaseOptions {
        include_zip: true,
        ..Default::default()
    };
    let result = obtainium_windows::source_policy::latest_checked(&project, &opts).unwrap();
    assert_eq!(result.license.as_ref().unwrap().id, "GPL-3.0-or-later");
    assert_eq!(result.assets.len(), 4);
    assert!(
        result
            .assets
            .iter()
            .all(|a| a.url.as_str() == DOWNLOADS && a.size > 0 && !a.has_verification())
    );
    eprintln!(
        "Blender {}: {} official Windows review rows",
        result.tag,
        result.assets.len()
    );
}
