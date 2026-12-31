use obtainium_windows::{Repo, Tracked, decode, latest, load, save};
use serde_json::{Value, json};

fn source() -> Repo {
    Repo::parse("Example/Tool").unwrap()
}

fn file(name: &str, url: &str) -> Value {
    json!({"name": name, "browser_download_url": url, "size": 1048576, "state": "uploaded"})
}

fn payload(assets: Vec<Value>) -> Value {
    json!({"tag_name": "v1.2.3", "published_at": "2025-05-10T00:01:00Z", "draft": false, "prerelease": false, "assets": assets})
}

#[test]
fn canonical_repository_identity() {
    for s in [
        "Example/Tool",
        " github.com/Example/Tool/ ",
        "https://www.github.com/Example/TOOL/releases/tag/v1.2.3",
    ] {
        assert_eq!(Repo::parse(s).unwrap().key(), "example/tool");
    }
    for s in [
        "http://github.com/example/tool",
        "https://example.test/example/tool",
        "https://github.com@example.test/example/tool",
        "https://name@github.com/example/tool",
        "https://github.com:1234/example/tool",
        "https://github.com/example/tool/blob/main/a",
        "https://github.com/abc",
        "https://github.com/example/tool%2Falias",
    ] {
        assert!(Repo::parse(s).is_err(), "accepted {s}");
    }
}

#[test]
fn only_uploaded_supported_matching_assets_survive() {
    let good = "https://github.com/Example/Tool/releases/download/v1.2.3/";
    let mut pending = file("pending.exe", &format!("{good}pending.exe"));
    pending["state"] = json!("new");
    let mut empty = file("empty.exe", &format!("{good}empty.exe"));
    empty["size"] = json!(0);
    let value = payload(vec![
        file(
            "tool_windows_x86_64.exe",
            &format!("{good}tool_windows_x86_64.exe"),
        ),
        file("tool-win-arm64.MSI", &format!("{good}tool-win-arm64.MSI")),
        file("tool-x86.msix", &format!("{good}tool-x86.msix")),
        file("tool.zip", &format!("{good}tool.zip")),
        file("tool.apk", &format!("{good}tool.apk")),
        file(
            "fake.exe",
            "https://example.test/Example/Tool/releases/download/v1.2.3/fake.exe",
        ),
        file(
            "wrong-repo.exe",
            "https://github.com/Example/Other/releases/download/v1.2.3/wrong-repo.exe",
        ),
        file(
            "wrong-tag.exe",
            "https://github.com/Example/Tool/releases/download/v2.0.0/wrong-tag.exe",
        ),
        file("queried.exe", &format!("{good}queried.exe?download=x")),
        file("mismatch.exe", &format!("{good}other.exe")),
        file("a/b.exe", &format!("{good}a%2Fb.exe")),
        pending,
        empty,
    ]);
    let r = decode(&source(), value.to_string().as_bytes()).unwrap();
    assert_eq!(r.tag, "v1.2.3");
    assert_eq!(r.published, "2025-05-10");
    assert_eq!(
        r.assets
            .iter()
            .map(|a| (a.name.as_str(), a.architecture()))
            .collect::<Vec<_>>(),
        [
            ("tool-win-arm64.MSI", "ARM64"),
            ("tool-x86.msix", "x86"),
            ("tool_windows_x86_64.exe", "x64")
        ]
    );
}

#[test]
fn drafts_prereleases_and_invalid_payloads_are_rejected() {
    for field in ["draft", "prerelease"] {
        let mut value = payload(vec![]);
        value[field] = json!(true);
        assert!(decode(&source(), value.to_string().as_bytes()).is_err());
    }
    assert!(decode(&source(), b"{}").is_err());
    assert!(
        decode(&source(), payload(vec![]).to_string().as_bytes())
            .unwrap()
            .assets
            .is_empty()
    );
}

#[test]
fn tracks_with_atomic_replacement_and_rejects_corruption() {
    let folder = std::env::temp_dir().join(format!(
        "obtainium-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = folder.join("apps.json");
    assert!(load(&path).unwrap().is_empty());
    let mut rows = vec![Tracked {
        repo: source(),
        recorded_tag: None,
        installed: None,
        skipped_tag: None,
        exclude_from_background: false,
        track_only: false,
        pinned: false,
        labels: Default::default(),
        options: Default::default(),
    }];
    save(&path, &rows).unwrap();
    assert_eq!(load(&path).unwrap(), rows);
    rows[0].recorded_tag = Some("v1.2.3".into());
    save(&path, &rows).unwrap();
    assert_eq!(load(&path).unwrap(), rows);
    assert!(!path.with_extension("json.tmp").exists());
    rows.push(rows[0].clone());
    save(&path, &rows).unwrap();
    assert!(load(&path).is_err());
    std::fs::write(&path, b"bad data").unwrap();
    assert!(load(&path).is_err());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
#[ignore = "requires live public GitHub API and its anonymous quota"]
fn live_public_release() {
    let release = latest(&Repo::parse("microsoft/PowerToys").unwrap()).unwrap();
    assert!(!release.assets.is_empty());
    assert!(release.assets.iter().any(|a| a.architecture() == "x64"));
    eprintln!(
        "PowerToys stable tag {}: {} supported assets",
        release.tag,
        release.assets.len()
    );
}

#[test]
#[ignore = "fetches harmless public release metadata and checksum text; executes nothing"]
fn live_download_checksum_text() {
    use obtainium_windows::{
        Asset,
        download::{fetch_verified, parse_sha256},
    };
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .timeout_global(Some(std::time::Duration::from_secs(20)))
            .build(),
    );
    let body = agent
        .get("https://api.github.com/repos/cli/cli/releases/latest")
        .header("User-Agent", "Obtainium-Windows-tests")
        .call()
        .unwrap()
        .into_body()
        .read_to_string()
        .unwrap();
    let release: Value = serde_json::from_str(&body).unwrap();
    let asset = release["assets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|asset| {
            asset["name"]
                .as_str()
                .is_some_and(|n| n.ends_with("_checksums.txt"))
        })
        .unwrap();
    let item = Asset {
        name: asset["name"].as_str().unwrap().into(),
        url: url::Url::parse(asset["browser_download_url"].as_str().unwrap()).unwrap(),
        size: asset["size"].as_u64().unwrap(),
        sha256: parse_sha256(asset["digest"].as_str().unwrap()),
    };
    assert!(item.size < 8192);
    assert!(item.name.ends_with("_checksums.txt"));
    let mut bytes = vec![];
    fetch_verified(&item, &mut bytes).unwrap();
    assert_eq!(bytes.len() as u64, item.size);
    eprintln!("Verified public checksum text: {} bytes", bytes.len());
}

#[test]
fn filters_and_older_fallback_are_explicit_and_prereleases_do_not_leak() {
    use obtainium_windows::{decode_github_list, release_options::ReleaseOptions};
    let mut beta = payload(vec![file(
        "tool-x64.msi",
        "https://github.com/example/tool/releases/download/v1.2.3/tool-x64.msi",
    )]);
    beta["prerelease"] = json!(true);
    beta["name"] = json!("Beta for Windows");
    let mut latest = payload(vec![file(
        "tool-x64.zip",
        "https://github.com/example/tool/releases/download/v1.2.2/tool-x64.zip",
    )]);
    latest["tag_name"] = json!("v1.2.2");
    latest["name"] = json!("Stable archive");
    let mut older = payload(vec![file(
        "tool-x64.msi",
        "https://github.com/example/tool/releases/download/v1.2.1/tool-x64.msi",
    )]);
    older["tag_name"] = json!("v1.2.1");
    older["name"] = json!("Stable Windows installer");
    let bytes = json!([beta, latest, older]).to_string();
    let mut opts = ReleaseOptions::default();
    let parse =
        |opts: &ReleaseOptions| decode_github_list(&source(), bytes.as_bytes(), opts).unwrap();
    assert_eq!(parse(&opts).tag, "v1.2.2");
    assert!(parse(&opts).assets.is_empty());
    opts.include_zip = true;
    assert_eq!(parse(&opts).assets.len(), 1);
    opts.package_filter = r"\.msi$".into();
    assert!(parse(&opts).assets.is_empty());
    opts.fallback_to_older_release = true;
    assert_eq!(parse(&opts).tag, "v1.2.1");
    opts.include_prereleases = true;
    assert_eq!(parse(&opts).tag, "v1.2.3");
    opts.release_filter = "^Stable".into();
    assert_eq!(parse(&opts).tag, "v1.2.1");
    opts.package_filter = "[".into();
    assert!(decode_github_list(&source(), bytes.as_bytes(), &opts).is_err());
}
