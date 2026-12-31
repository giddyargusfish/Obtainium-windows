use obtainium_windows::{
    Asset, Forge,
    compat::{Architecture, Device, Fit, PackageAction, package_action},
};
use url::Url;

fn asset(name: &str) -> Asset {
    // Even a synthetic byte-bearing exact hash and size cannot enable direct
    // installer staging for a review-only source.
    Asset {
        name: name.into(),
        size: 1234,
        sha256: Some([1; 32]),
        url: Url::parse("https://example.invalid/synthetic").unwrap(),
    }
}
fn device(host: Architecture, guest: Vec<Architecture>) -> Device {
    Device {
        host: Some(host),
        guests: guest,
        version: Some((10, 0, 22631)),
        ..Default::default()
    }
}

#[test]
fn verified_installer_path_stays_available_only_on_nonreview_sources() {
    let x64 = device(Architecture::X64, Vec::new());
    let exe = asset("program-5.3.1-windows-x64-setup.exe");
    assert_eq!(
        package_action(Forge::GitHub, &exe, &x64),
        PackageAction::Install(Fit::Native)
    );
    assert_eq!(
        package_action(Forge::SourceForge, &exe, &x64),
        PackageAction::Install(Fit::Native)
    );
    for forge in [Forge::Appcast, Forge::Jenkins, Forge::SourceHut] {
        assert_eq!(
            package_action(forge, &exe, &x64),
            PackageAction::ReviewFile(Fit::Manual)
        );
    }
    for forge in [Forge::GitLab, Forge::Codeberg, Forge::Gimp] {
        assert_eq!(
            package_action(forge, &exe, &x64),
            PackageAction::ReviewPublisher("publisher review only")
        );
    }
    for forge in [Forge::Vlc, Forge::Krita, Forge::Blender] {
        assert_eq!(
            package_action(forge, &exe, &x64),
            PackageAction::ReviewPublisher("host arch label; review only")
        );
    }
}

#[test]
fn curated_arm64_archive_and_msi_are_both_incompatible_on_x64() {
    let x64 = device(Architecture::X64, Vec::new());
    for name in [
        "blender-5.3.1-windows-arm64.msi",
        "blender-5.3.1-windows-arm64.zip",
    ] {
        let row = asset(name);
        assert_eq!(
            package_action(Forge::Blender, &row, &x64),
            PackageAction::Incompatible
        );
    }
    let unknown = Device::default();
    assert_eq!(
        package_action(
            Forge::Blender,
            &asset("blender-5.3.1-windows-arm64.zip"),
            &unknown
        ),
        PackageAction::ReviewPublisher("arch unconfirmed; review only")
    );
}

#[test]
fn arm64_host_guest_labels_do_not_assert_msi_emulation_or_portable_support() {
    let arm = device(Architecture::Arm64, vec![Architecture::X64]);
    let x64_msi = asset("blender-5.3.1-windows-x64.msi");
    let native = asset("blender-5.3.1-windows-arm64.msi");
    let x64_zip = asset("blender-5.3.1-windows-x64.zip");
    assert_eq!(
        package_action(Forge::Blender, &x64_msi, &arm),
        PackageAction::ReviewPublisher("non-native MSI; review only")
    );
    assert_eq!(
        package_action(Forge::Blender, &native, &arm),
        PackageAction::ReviewPublisher("host arch label; review only")
    );
    assert_eq!(
        package_action(Forge::Blender, &x64_zip, &arm),
        PackageAction::ReviewPublisher("guest arch label; review only")
    );
    assert_eq!(
        package_action(
            Forge::Blender,
            &x64_zip,
            &device(Architecture::Arm64, Vec::new())
        ),
        PackageAction::Incompatible
    );
    assert_eq!(
        package_action(Forge::GitHub, &x64_zip, &arm),
        PackageAction::ReviewFile(Fit::Manual)
    );
}
