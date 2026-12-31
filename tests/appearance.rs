#![cfg(feature = "qa-fixtures")]

mod common;
use obtainium_windows::appearance::{Brightness, Change, Profile, ThemeChoice};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "obtainium-appearance-{}-{}",
                common::run_id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("Could not reserve isolated profile: {err}"),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn choices_roundtrip_separately_without_persisting_system_colors() {
    let root = Scratch::new();
    let appearance = root.0.join("appearance.json");
    let adjacent = [
        ("apps.json", b"[]".as_slice()),
        ("list-view.json", b"local-view"),
        ("check-preferences.json", b"check-fixture"),
        ("background.json", b"background-fixture"),
    ];
    for (name, data) in adjacent {
        std::fs::write(root.0.join(name), data).unwrap();
    }
    let mut profile = Profile::read(&root.0).unwrap();
    assert_eq!(profile.choice(), None);
    assert!(!appearance.exists());
    for (choice, serialized) in [
        (ThemeChoice::Light, "light"),
        (ThemeChoice::Dark, "dark"),
        (ThemeChoice::System, "system"),
    ] {
        assert_eq!(profile.save_choice(choice).unwrap(), Change::Saved);
        assert_eq!(Profile::read(&root.0).unwrap().choice(), Some(choice));
        let written = std::fs::read(&appearance).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&written).unwrap(),
            serde_json::json!({"schema": 1, "theme": serialized})
        );
        assert_eq!(profile.save_choice(choice).unwrap(), Change::Unchanged);
        assert_eq!(std::fs::read(&appearance).unwrap(), written);
    }
    let before = std::fs::read(&appearance).unwrap();
    assert_eq!(
        ThemeChoice::Light.effective(Brightness::Dark),
        Brightness::Light
    );
    assert_eq!(
        ThemeChoice::Dark.effective(Brightness::Light),
        Brightness::Dark
    );
    assert_eq!(
        ThemeChoice::System.effective(Brightness::Light),
        Brightness::Light
    );
    assert_eq!(
        ThemeChoice::System.effective(Brightness::Dark),
        Brightness::Dark
    );
    assert_eq!(std::fs::read(&appearance).unwrap(), before);
    for (name, data) in adjacent {
        assert_eq!(std::fs::read(root.0.join(name)).unwrap(), data);
    }
}

#[test]
fn stale_snapshot_never_overwrites_another_choice_or_a_new_file() {
    let root = Scratch::new();
    let file = root.0.join("appearance.json");
    let mut stale = Profile::read(&root.0).unwrap();
    let mut current = Profile::read(&root.0).unwrap();
    current.save_choice(ThemeChoice::System).unwrap();
    let before = std::fs::read(&file).unwrap();
    assert!(
        stale
            .save_choice(ThemeChoice::Light)
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(stale.choice(), None);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let mut older = Profile::read(&root.0).unwrap();
    current.save_choice(ThemeChoice::Dark).unwrap();
    let before = std::fs::read(&file).unwrap();
    assert!(
        older
            .save_choice(ThemeChoice::Light)
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(older.choice(), Some(ThemeChoice::System));
    assert_eq!(std::fs::read(&file).unwrap(), before);
}

#[test]
fn invalid_values_never_become_a_saved_or_default_choice() {
    let root = Scratch::new();
    let path = root.0.join("appearance.json");
    for invalid in [
        b"{}".to_vec(),
        br#"{"schema":2,"theme":"light"}"#.to_vec(),
        br#"{"schema":1,"theme":"auto"}"#.to_vec(),
        br#"{"schema":1,"theme":"dark","theme":"light"}"#.to_vec(),
        br#"{"schema":1,"theme":"light","system_dark":true}"#.to_vec(),
        vec![b' '; 4097],
    ] {
        std::fs::write(&path, &invalid).unwrap();
        assert!(Profile::read(&root.0).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), invalid);
    }
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(Profile::read(&root.0).is_err());
    assert!(path.is_dir());
    assert!(Profile::read(std::path::Path::new("relative-profile")).is_err());
}
