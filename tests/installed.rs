use obtainium_windows::{
    InstalledApp, InstalledIdentity, installed::msi_upgrade_code, resolve_installed,
};

#[test]
fn upgrade_code_requires_the_exact_guid_shape() {
    let guid = "123456ab-2345-abcd-1234-abcd55559677";
    assert_eq!(
        msi_upgrade_code(guid).as_deref(),
        Some("{123456AB-2345-ABCD-1234-ABCD55559677}")
    );
    assert_eq!(
        msi_upgrade_code(&format!(" {{{guid}}} ")),
        msi_upgrade_code(guid)
    );
    for invalid in [
        "",
        "00000000-0000-0000-0000-000000000000",
        "{123456ab-2345-abcd-1234-abcd55559677",
        "123456ab_2345-abcd-1234-abcd55559677",
        "123456ab-2345-abcd-1234-abcd5555967z",
    ] {
        assert!(msi_upgrade_code(invalid).is_none(), "{invalid}");
    }
}

#[test]
fn msi_refresh_keeps_the_exact_family_context_and_publisher() {
    let id = InstalledIdentity {
        id: "msifamily:{123456AB-2345-ABCD-1234-ABCD55559677}:machine".into(),
        name: "Example 1.0".into(),
        publisher: "Upstream".into(),
    };
    let mut entry = InstalledApp {
        identity: id.clone(),
        version: "2.0".into(),
    };
    entry.identity.name = "Example 2.0".into();
    assert!(resolve_installed(&id, std::slice::from_ref(&entry)).is_some());
    assert!(resolve_installed(&id, &[entry.clone(), entry.clone()]).is_none());
    entry.identity.publisher = "Other publisher".into();
    assert!(resolve_installed(&id, &[entry.clone()]).is_none());
    entry.identity.publisher = id.publisher.clone();
    entry.identity.id = entry.identity.id.replace(":machine", ":current-user");
    assert!(resolve_installed(&id, &[entry]).is_none());
}

#[test]
fn msix_preserves_exact_family_and_rejects_resource_or_other_publisher() {
    use obtainium_windows::installed::{msix_family_name, msix_package_version};
    let family = "Org.Example_q1w2e3r4t5y6z";
    let full = "Org.Example_1.2.30.0_x64__q1w2e3r4t5y6z";
    assert_eq!(msix_family_name(family).as_deref(), Some(family));
    assert!(msix_family_name(full).is_none());
    assert!(msix_family_name(".\\not-a-package_q1w2e3r4t5y6z").is_none());
    assert_eq!(msix_package_version(family, full).unwrap().1, "1.2.30.0");
    assert!(msix_package_version(family, full).unwrap().3);
    assert!(
        !msix_package_version(family, "Org.Example_1.2.30.0_x64_en-us_q1w2e3r4t5y6z")
            .unwrap()
            .3
    );
    for invalid in [
        "Org.Example_1.2.30.0_x64__a1w2e3r4t5y6z",
        "Org.Example_1.2.65536.0_x64__q1w2e3r4t5y6z",
        "Org.Different_1.2.30.0_x64__q1w2e3r4t5y6z",
    ] {
        assert!(msix_package_version(family, invalid).is_none(), "{invalid}");
    }
}
