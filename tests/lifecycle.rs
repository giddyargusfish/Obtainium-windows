use obtainium_windows::{
    Asset, InstalledApp, InstalledIdentity, Repo,
    compat::{Architecture::*, Device, Fit, architecture, classify, recommend},
    decode,
    download::{parse_sha256, redirect_target, verify_stream},
    resolve_installed,
};
use serde_json::json;
use url::Url;

const SHA: &str = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // abc fixture
fn asset(name: &str) -> Asset {
    Asset {
        name: name.into(),
        url: Url::parse(&format!(
            "https://github.com/example/tool/releases/download/v1/{name}"
        ))
        .unwrap(),
        size: 3,
        sha256: parse_sha256(SHA),
    }
}
fn device() -> Device {
    Device {
        host: Some(Arm64),
        process: Some(X64),
        guests: vec![X64, X86],
        version: Some((10, 0, 26100)),
    }
}

#[test]
fn explicit_architecture_tokens_do_not_hide_conflicts() {
    assert_eq!(architecture("app-x86_64-setup.exe"), Some(X64));
    assert_eq!(architecture("app-x86_64-x86-setup.exe"), None);
    assert_eq!(architecture("app-arm64-x64-setup.exe"), None);
    assert_eq!(architecture("app-arm64ec-setup.exe"), None);
    assert_eq!(architecture("app-notx64-setup.exe"), None);
    assert_eq!(
        architecture("vlc-3.0.24-winarm64.exe"),
        Some(obtainium_windows::compat::Architecture::Arm64)
    );
}
#[test]
fn host_architecture_beats_process_architecture() {
    let d = device();
    let assets = [asset("app-x64-setup.exe"), asset("app-arm64-setup.exe")];
    assert_eq!(classify(&assets[0], &d), Fit::Emulated);
    assert_eq!(classify(&assets[1], &d), Fit::Native);
    assert_eq!(recommend(&assets, &d), Some(1));
    let d = Device {
        guests: vec![X86],
        ..d
    };
    assert_eq!(classify(&assets[0], &d), Fit::Incompatible);
    assert_eq!(recommend(&assets[..1], &d), None);
    assert_eq!(classify(&assets[1], &Device::default()), Fit::Unknown);
}
#[test]
fn ambiguities_and_unsupported_formats_do_not_auto_choose() {
    let d = device();
    for other in [
        "app-arm64-user-setup.exe",
        "app-arm64.msi",
        "app-setup.exe",
        "app-arm64-cli.exe",
    ] {
        let r = recommend(&[asset("app-arm64-setup.exe"), asset(other)], &d);
        if other.ends_with("cli.exe") {
            assert_eq!(r, Some(0));
        } else {
            assert_eq!(r, None, "{other}");
        }
    }
    for name in [
        "app-x64.msi",
        "app-arm64.msix",
        "app-arm64-portable.exe",
        "app-arm64-win10-setup.exe",
    ] {
        assert_eq!(classify(&asset(name), &d), Fit::Manual, "{name}");
    }
    let old = Device {
        version: Some((10, 0, 19045)),
        ..d
    };
    assert_eq!(
        classify(&asset("app-x64-win11-setup.exe"), &old),
        Fit::Manual
    );
    let mut no_digest = asset("app-arm64-setup.exe");
    no_digest.sha256 = None;
    assert_eq!(classify(&no_digest, &old), Fit::Unknown);
}
#[test]
fn release_metadata_populates_digest_only_if_valid() {
    let repo = Repo::parse("example/tool").unwrap();
    let value = json!({"tag_name":"v1", "published_at":"2026-02-27T03:00:00Z", "draft":false, "prerelease":false,
        "assets":[{"name":"tool-arm64.msi", "browser_download_url":"https://github.com/example/tool/releases/download/v1/tool-arm64.msi", "state":"uploaded", "size":3, "digest":SHA}]});
    let release = decode(&repo, value.to_string().as_bytes()).unwrap();
    assert_eq!(release.assets[0].sha256, parse_sha256(SHA));
    assert!(parse_sha256("sha512:abc").is_none());
    assert!(parse_sha256("sha256:123").is_none());
}
#[test]
fn download_size_digest_redirect_and_write_checks_fail_closed() {
    let digest = parse_sha256(SHA).unwrap();
    let mut output = vec![];
    assert!(verify_stream(&b"abc"[..], &mut output, 3, &digest).is_ok());
    assert_eq!(output, b"abc");
    for (p, len) in [
        (&b"abcx"[..], 3),
        (&b"abc"[..], 4),
        (&b"abb"[..], 3),
        (&b""[..], 0),
    ] {
        assert!(verify_stream(p, std::io::sink(), len, &digest).is_err());
    }
    let origin = asset("setup.exe").url;
    assert!(
        redirect_target(
            &origin,
            "https://release-assets.githubusercontent.com/download/a?sig=x"
        )
        .is_some()
    );
    for dest in [
        "https://release-assets.githubusercontent.com.fake.test/a",
        "http://release-assets.githubusercontent.com/a",
        "https://release-assets.githubusercontent.com:84/a",
        "https://x@release-assets.githubusercontent.com/a",
        "/elsewhere",
    ] {
        assert!(redirect_target(&origin, dest).is_none(), "{dest}");
    }
}
#[test]
fn registry_binding_has_no_fuzzy_or_ambiguous_match() {
    let identity = InstalledIdentity {
        id: "user:{ABC}".into(),
        name: "Tool".into(),
        publisher: "Publisher".into(),
    };
    let renamed_key = InstalledIdentity {
        id: "user:{DEF}".into(),
        ..identity.clone()
    };
    let same = InstalledApp {
        identity: identity.clone(),
        version: "1.2.0.9".into(),
    };
    let other = InstalledApp {
        identity: renamed_key,
        version: "2.0".into(),
    };
    let changed_publisher = InstalledApp {
        identity: InstalledIdentity {
            publisher: "Other".into(),
            ..identity.clone()
        },
        version: "2.0".into(),
    };
    assert!(resolve_installed(&identity, &[other]).is_none());
    assert!(resolve_installed(&identity, &[changed_publisher]).is_none());
    assert!(resolve_installed(&identity, &[same.clone(), same.clone()]).is_none());
    assert_eq!(
        resolve_installed(&identity, &[same]).unwrap().version,
        "1.2.0.9"
    );
}

#[test]
fn pe_and_msi_metadata_must_declare_a_supported_installer_architecture() {
    use obtainium_windows::compat::{msi_template, pe_machine};
    use std::io::Cursor;
    let mut pe = [0u8; 128];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 64;
    pe[64..68].copy_from_slice(b"PE\0\0");
    pe[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
    pe[84] = 2;
    pe[86] = 2;
    pe[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
    assert_eq!(pe_machine(Cursor::new(pe)), Some(X64));
    pe[87] = 0x20;
    assert_eq!(pe_machine(Cursor::new(pe)), None); // DLL, not installer executable
    assert_eq!(pe_machine(Cursor::new(&pe[..65])), None);
    assert_eq!(msi_template("Arm64;1033"), Some(Arm64));
    assert_eq!(msi_template("x64;0"), Some(X64));
    assert_eq!(msi_template("Intel;1033"), Some(X86));
    assert_eq!(msi_template("Intel,x64;1033"), None);
    assert_eq!(msi_template(";1033"), None);
}
