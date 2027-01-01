mod common;
use obtainium_windows::{InstalledIdentity, Tracked, translation::plan};
use serde_json::json;

#[test]
fn android_import_separates_tags_and_installed_identity_and_never_replaces() {
    let archived = json!({"schemaVersion":3, "apps": [
        {"url":"https://github.com/Example/App", "installedVersion":"9.1", "pinned":true,
          "additionalSettings": "{\"trackOnly\":true,\"github-creds\":\"not imported\"}"},
        {"url":"https://github.com/example/app"},
        {"url":"https://f-droid.org/packages/org.example.App"}
    ]});
    let imported = plan(archived.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(imported.unsupported, 1);
    assert_eq!(imported.duplicates, 1);
    assert!(imported.foreign);
    let first = &imported.add[0];
    assert_eq!(first.recorded_tag, None);
    assert!(first.pinned && first.track_only);
    assert!(first.installed.is_none());
    assert_eq!(
        plan(archived.to_string().as_bytes(), &imported.add)
            .unwrap()
            .add
            .len(),
        0
    );
}
#[test]
fn preview_tags_are_preserved_but_native_identity_requires_a_new_link() {
    let preview = json!({"obtainiumWindows":1,"apps":[{"url":"https://codeberg.org/a/b","recordedVersion":"v1","skippedVersion":"v2"}]});
    let suggested = plan(preview.to_string().as_bytes(), &[]).unwrap();
    let mut item: Tracked = suggested.add[0].clone();
    assert_eq!(item.recorded_tag.as_deref(), Some("v1"));
    assert_eq!(item.skipped_tag.as_deref(), Some("v2"));
    item.installed = Some(InstalledIdentity {
        id: "user:test".into(),
        name: "Test".into(),
        publisher: "Example".into(),
    });
    let native = json!({"obtainiumWindowsNative":1,"apps":[item]});
    let read = plan(native.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(read.local_links_stripped, 1);
    assert_eq!(read.add[0].installed, None);
    assert_eq!(
        read.add[0].recorded_tag.as_deref().unwrap_or_default(),
        "v1"
    );
}

#[test]
fn app_labels_follow_the_source_in_a_backup_without_machine_identity() {
    let initial = json!({"apps":[
        {"url":"https://github.com/example/app","name":"Original", "author":"Publisher", "categories":["Graphics, Video", "Tools"], "additionalSettings":{"appName":"Art Studio","appAuthor":"Local author"}},
        {"url":"https://gitlab.com/example/other","name":"Broken\u{202e}","category":"Old category"}
    ]});
    let plan = |raw: &serde_json::Value| {
        obtainium_windows::translation::plan(raw.to_string().as_bytes(), &[]).unwrap()
    };
    let mut result = plan(&initial);
    assert_eq!(result.labels_adjusted, 1);
    assert_eq!(result.add[0].labels.name, "Art Studio");
    assert_eq!(result.add[0].labels.author, "Local author");
    assert_eq!(
        result.add[0].labels.categories,
        ["Graphics, Video", "Tools"]
    );
    assert_eq!(result.add[1].labels.name, "");
    assert_eq!(result.add[1].labels.categories, ["Old category"]);
    result.add[0].installed = Some(InstalledIdentity {
        id: "portable:C:\\example.exe".into(),
        name: "Example".into(),
        publisher: String::new(),
    });
    let path = std::env::temp_dir().join(format!("obtainium-labels-{}.json", common::run_id()));
    obtainium_windows::translation::write(&path, &result.add).unwrap();
    let backup = std::fs::read(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(!String::from_utf8_lossy(&backup).contains("example.exe"));
    let restored = obtainium_windows::translation::plan(&backup, &[]).unwrap();
    assert_eq!(restored.add[0].labels, result.add[0].labels);
    assert_eq!(restored.add[0].repo, result.add[0].repo);
    assert!(restored.add[0].installed.is_none());
}

#[test]
fn android_title_filter_inversion_survives_import_and_native_backup() {
    let android = json!({"apps":[
        {"url":"https://github.com/a/inverted", "additionalSettings":
            "{\"filterReleaseTitlesByRegEx\":\"beta\",\"invertReleaseTitlesFilter\":true}"},
        {"url":"https://github.com/a/empty", "additionalSettings":
            "{\"invertReleaseTitlesFilter\":true}"}
    ]});
    let imported = plan(android.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(imported.add[0].options.release_filter, "beta");
    assert!(imported.add[0].options.invert_release_filter);
    assert!(!imported.add[1].options.invert_release_filter);
    let native = json!({"obtainiumWindowsNative":1,"apps":imported.add});
    let restored = plan(native.to_string().as_bytes(), &[]).unwrap();
    assert!(restored.add[0].options.invert_release_filter);
}

#[test]
fn android_release_notes_filter_is_carried_for_github_style_sources_only() {
    let settings = "{\"filterReleaseNotesByRegEx\":\"stable\",\"invertReleaseNotesFilter\":true}";
    let android = json!({"apps":[
        {"url":"https://github.com/a/b", "additionalSettings": settings},
        {"url":"https://gitlab.com/a/b", "additionalSettings": settings}
    ]});
    let imported = plan(android.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(imported.add[0].options.notes_filter, "stable");
    assert!(imported.add[0].options.invert_notes_filter);
    assert!(imported.add[1].options.notes_filter.is_empty());
    let native = json!({"obtainiumWindowsNative":1,"apps":imported.add});
    let restored = plan(native.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(restored.add[0].options, imported.add[0].options);
}

#[test]
fn android_web_page_sources_keep_their_link_rules() {
    let settings = json!({
        "intermediateLink": [
            {"customLinkFilterRegex": "v[0-9]+/$", "autoLinkFilterByArch": true},
            {"customLinkFilterRegex": ""}
        ],
        "customLinkFilterRegex": "setup",
        "sortByLastLinkSegment": true,
        "versionExtractionRegEx": "([0-9.]+)\\.exe",
        "matchGroupToUse": "1",
        "apkFilterRegEx": "portable",
        "invertAPKFilter": true,
        "filterReleaseTitlesByRegEx": "stable",
        "requestHeader": [{"requestHeader": "User-Agent: Mozilla/5.0"}]
    })
    .to_string();
    let android = json!({"apps":[
        {"url":"https://tool.example/downloads", "overrideSource":"HTML",
         "additionalSettings": settings},
        {"url":"https://other.example/get", "additionalSettings": settings},
        {"url":"https://secret.example/get", "overrideSource":"HTML",
         "additionalSettings":
            "{\"requestHeader\":[{\"requestHeader\":\"Authorization: synthetic\"}]}"},
        {"url":"https://query.example/get?token=synthetic", "overrideSource":"HTML",
         "additionalSettings": "{}"},
        {"url":"https://unknown.example/get", "additionalSettings": "{}"}
    ]});
    let imported = plan(android.to_string().as_bytes(), &[]).unwrap();
    assert_eq!((imported.add.len(), imported.unsupported), (2, 3));
    let options = &imported.add[0].options;
    assert!(options.release_filter.is_empty() && options.package_filter.is_empty());
    let rules = options.page_rules.as_ref().unwrap();
    assert_eq!(rules.steps.len(), 1);
    assert!(rules.steps[0].by_architecture);
    assert_eq!(rules.links.filter, "setup");
    assert!(rules.links.sort_by_last_segment);
    assert_eq!(rules.version_rule, "([0-9.]+)\\.exe");
    assert_eq!(rules.match_group, "1");
    assert_eq!(rules.package_filter, "portable");
    assert!(rules.invert_package_filter && !rules.version_is_date && !rules.direct_file);
    let native = json!({"obtainiumWindowsNative":1,"apps":imported.add});
    let restored = plan(native.to_string().as_bytes(), &[]).unwrap();
    assert_eq!(restored.add[0].options, imported.add[0].options);
    assert!(
        !serde_json::to_string(&restored.add)
            .unwrap()
            .contains("synthetic")
    );
}
