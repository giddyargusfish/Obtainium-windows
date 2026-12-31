use obtainium_windows::{
    Repo, Tracked,
    age_preferences::{Profile, Resolution},
    release_age::{Context, MinimumAge, Slot},
};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "obtainium-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn app(url: &str, tags: bool) -> Tracked {
    serde_json::from_value(json!({"repo": Repo::parse(url).unwrap(), "recorded_tag": "v7", "options": {"track_tags": tags}})).unwrap()
}

#[test]
fn defaults_and_overrides_bind_to_exact_source_and_do_not_edit_other_profile_files() {
    let folder = Temp::new("release-age");
    let file = folder.path().join("release-age.json");
    let apps = folder.path().join("apps.json");
    let report = folder.path().join("background.json");
    fs::write(&apps, b"apps fixture").unwrap();
    fs::write(&report, b"report fixture").unwrap();
    let github = app("example/tool", false);
    let codeberg = app("https://codeberg.org/example/tool", false);
    let tags = app("example/tool", true);
    let mut profile = Profile::read(folder.path()).unwrap();
    assert_eq!(
        profile.preferences.resolve(&github).unwrap(),
        Resolution::Off
    );
    profile.save().unwrap();
    assert!(!file.exists());
    profile.preferences.set_default(7).unwrap();
    let inherited = MinimumAge::resolve(7, None).unwrap();
    assert_eq!(
        profile.preferences.resolve(&github).unwrap(),
        Resolution::GitHubRelease(inherited)
    );
    assert_eq!(
        profile.preferences.resolve(&codeberg).unwrap(),
        Resolution::Unsupported(inherited)
    );
    assert_eq!(
        profile.preferences.resolve(&tags).unwrap(),
        Resolution::Unsupported(inherited)
    );
    profile
        .preferences
        .set_override(&github.repo, Some(0))
        .unwrap();
    profile.save().unwrap();
    let mut reopened = Profile::read(folder.path()).unwrap();
    assert_eq!(reopened.preferences, profile.preferences);
    assert_eq!(
        reopened
            .preferences
            .override_days(&Repo::parse("https://github.com/EXAMPLE/Tool/releases").unwrap()),
        Some(0)
    );
    assert_eq!(
        reopened.preferences.resolve(&github).unwrap(),
        Resolution::Off
    );
    assert_eq!(
        reopened.preferences.resolve(&codeberg).unwrap(),
        Resolution::Unsupported(inherited)
    );
    reopened
        .preferences
        .set_override(&github.repo, None)
        .unwrap();
    reopened.save().unwrap();
    assert_eq!(
        Profile::read(folder.path())
            .unwrap()
            .preferences
            .resolve(&github)
            .unwrap(),
        Resolution::GitHubRelease(inherited)
    );
    assert_eq!(fs::read(apps).unwrap(), b"apps fixture");
    assert_eq!(fs::read(report).unwrap(), b"report fixture");
}

#[test]
fn corrupt_future_unknown_duplicate_or_oversized_preferences_do_not_supply_an_age() {
    let folder = Temp::new("bad-release-age");
    let file = folder.path().join("release-age.json");
    for bad in [
        b"{}".to_vec(),
        b"{\"schema\":2,\"default_days\":1,\"overrides\":[]}".to_vec(),
        b"{\"schema\":1,\"default_days\":6,\"overrides\":[]}".to_vec(),
        b"{\"schema\":1,\"default_days\":0,\"overrides\":[],\"schedule\":true}".to_vec(),
        b"{\"schema\":1,\"default_days\":0,\"overrides\":[{\"source\":\"example/tool\",\"days\":1},{\"source\":\"example/tool\",\"days\":0}]}".to_vec(),
        b"{\"schema\":1,\"default_days\":0,\"overrides\":[{\"source\":\"Example/tool\",\"days\":1}]}".to_vec(),
        vec![b' '; 262_145],
    ] {
        fs::write(&file, &bad).unwrap();
        assert!(Profile::read(folder.path()).is_err());
        assert_eq!(fs::read(&file).unwrap(), bad);
    }
}

#[test]
fn a_saved_change_or_corrupt_replacement_cannot_be_overwritten_by_an_open_editor() {
    let folder = Temp::new("stale-release-age");
    let file = folder.path().join("release-age.json");
    let github = app("example/tool", false);
    let mut earlier = Profile::read(folder.path()).unwrap();
    let mut latest = Profile::read(folder.path()).unwrap();
    latest.preferences.set_default(1).unwrap();
    latest.save().unwrap();
    earlier.preferences.set_default(7).unwrap();
    assert!(earlier.save().is_err());
    assert_eq!(
        Profile::read(folder.path())
            .unwrap()
            .preferences
            .default_days(),
        1
    );
    let Resolution::GitHubRelease(old_age) = latest.preferences.resolve(&github).unwrap() else {
        panic!()
    };
    let mut slot = Slot::default();
    let old = Context::new(&github, old_age);
    let pending = slot.begin(old.clone());
    latest.preferences.set_default(7).unwrap();
    latest.save().unwrap();
    let Resolution::GitHubRelease(new_age) = latest.preferences.resolve(&github).unwrap() else {
        panic!()
    };
    assert!(slot.for_current(&Context::new(&github, new_age)).is_none());
    slot.invalidate();
    assert!(!slot.finish(pending.decode(Err("no fixture bytes".into()), UNIX_EPOCH)));
    fs::write(&file, b"bad replacement").unwrap();
    assert!(latest.save().is_err());
    assert_eq!(fs::read(&file).unwrap(), b"bad replacement");
}

#[test]
fn preference_preview_warns_about_exact_unsupported_sources_and_writes_only_on_confirm() {
    use obtainium_windows::age_preferences::{Apply, Edit, Preview};
    let folder = Temp::new("age-preview");
    let tracked = vec![
        app("example/tool", false),
        app("codeberg.org/example/tool", false),
        app("example/tags", true),
    ];
    let file = folder.path().join("release-age.json");
    let preview = Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(7)).unwrap();
    assert!(preview.changed());
    assert_eq!(preview.impact().github_release_sources, 1);
    assert_eq!(
        preview.impact().unsupported_sources,
        ["codeberg.org/example/tool", "example/tags"]
    );
    assert!(preview.summary().contains("Their package actions stay off"));
    assert_eq!(preview.apply(&tracked, false).unwrap(), Apply::Canceled);
    assert!(!file.exists());
    let preview = Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(7)).unwrap();
    let Apply::Updated(prefs) = preview.apply(&tracked, true).unwrap() else {
        panic!("must save the confirmed edit")
    };
    assert_eq!(prefs.default_days(), 7);
    assert!(file.exists());
    let preview = Preview::prepare(
        folder.path(),
        &tracked,
        Edit::SourceDays {
            source: tracked[1].repo.clone(),
            days: Some(0),
        },
    )
    .unwrap();
    assert_eq!(preview.impact().unsupported_sources, ["example/tags"]);
    let Apply::Updated(prefs) = preview.apply(&tracked, true).unwrap() else {
        panic!("must save override")
    };
    assert_eq!(prefs.resolve(&tracked[1]).unwrap(), Resolution::Off);
    assert!(matches!(
        prefs.resolve(&tracked[2]).unwrap(),
        Resolution::Unsupported(_)
    ));
    let again = Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(7)).unwrap();
    assert!(!again.changed());
    assert_eq!(again.apply(&tracked, true).unwrap(), Apply::Unchanged);
}

#[test]
fn a_preview_does_not_apply_after_source_or_profile_changes() {
    use obtainium_windows::age_preferences::{Edit, Preview};
    let folder = Temp::new("stale-age-preview");
    let source = app("example/tool", false);
    let tracked = vec![source.clone()];
    let file = folder.path().join("release-age.json");
    let preview = Preview::prepare(
        folder.path(),
        &tracked,
        Edit::SourceDays {
            source: source.repo.clone(),
            days: Some(1),
        },
    )
    .unwrap();
    assert!(preview.apply(&[], true).is_err());
    let preview = Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(1)).unwrap();
    let changed = vec![app("example/tool", true)];
    assert!(preview.apply(&changed, true).is_err());
    assert!(!file.exists());
    let preview = Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(1)).unwrap();
    fs::write(&file, b"new unknown bytes").unwrap();
    assert!(preview.apply(&tracked, true).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"new unknown bytes");
    assert!(Preview::prepare(folder.path(), &tracked, Edit::GlobalDays(0)).is_err());
}
