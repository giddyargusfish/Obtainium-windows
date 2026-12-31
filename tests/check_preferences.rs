mod common;
use obtainium_windows::check_preferences::Preferences;

#[test]
fn missing_is_off_and_toggling_only_changes_a_profile_preference() {
    let root = std::env::temp_dir().join(format!("obtainium-open-preference-{}", common::run_id()));
    std::fs::create_dir_all(&root).unwrap();
    let apps = root.join("apps.json");
    let background = root.join("background.json");
    std::fs::write(&apps, b"[]").unwrap();
    std::fs::write(&background, b"fixture").unwrap();
    assert_eq!(Preferences::read(&root).unwrap(), Preferences::default());
    assert!(!root.join("check-preferences.json").exists());
    let on = Preferences {
        check_on_open: true,
    };
    on.write(&root).unwrap();
    assert_eq!(Preferences::read(&root).unwrap(), on);
    Preferences::default().write(&root).unwrap();
    assert!(!Preferences::read(&root).unwrap().check_on_open);
    assert_eq!(std::fs::read(&apps).unwrap(), b"[]");
    assert_eq!(std::fs::read(&background).unwrap(), b"fixture");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn corrupt_unknown_and_oversized_preferences_dont_enable_requests() {
    let root = std::env::temp_dir().join(format!("obtainium-open-corrupt-{}", common::run_id()));
    std::fs::create_dir_all(&root).unwrap();
    let pref = root.join("check-preferences.json");
    for invalid in [
        b"{\"check_on_open\":\"yes\"}".to_vec(),
        b"{\"check_on_open\":true,\"scheduler\":true}".to_vec(),
        b"{\"check_on_open\":true,\"check_on_open\":false}".to_vec(),
        vec![b' '; 4097],
    ] {
        std::fs::write(&pref, &invalid).unwrap();
        assert!(Preferences::read(&root).is_err());
        assert_eq!(std::fs::read(&pref).unwrap(), invalid);
    }
    std::fs::remove_dir_all(root).unwrap();
}
