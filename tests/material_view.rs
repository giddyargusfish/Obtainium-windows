#![cfg(feature = "qa-fixtures")]

use obtainium_windows::{
    Repo, Tracked,
    age_preferences::Preferences,
    compat::{Architecture, Device},
    foreground_release::ForegroundRelease,
    material_view::{Primary, foreground::Detail, inspect, library::Frame},
    release_binding::{Reply, SourceScope},
    source_policy::checked_github_fixture,
    view::{Collapsed, Settings, Sort},
};
use serde_json::json;
use std::{sync::Arc, time::SystemTime};

fn app(key: &str) -> Tracked {
    serde_json::from_value(
        json!({"repo":Repo::parse(key).unwrap(),"recorded_tag":null,"labels":{"name":"Demo App"}}),
    )
    .unwrap()
}
fn device() -> Device {
    Device {
        host: Some(Architecture::X64),
        process: Some(Architecture::X64),
        ..Default::default()
    }
}
fn reply(item: &Tracked, licensed: bool, names: &[&str]) -> Reply<ForegroundRelease> {
    let release = json!({"tag_name":"v9.8.7", "draft":false, "prerelease":false,
        "published_at":"2026-12-21T08:00:00Z", "body":"Offline fixture summary.", "assets": names.iter().map(|name| json!({
            "name":name, "size":1048576, "state":"uploaded", "digest":format!("sha256:{}", "1".repeat(64)),
            "browser_download_url":format!("https://github.com/{}/releases/download/v9.8.7/{name}", item.repo.key()),
        })).collect::<Vec<_>>()});
    let license = json!({"path":"LICENSE", "html_url":format!("https://github.com/{}/blob/refs/tags/v9.8.7/LICENSE", item.repo.key()),
        "license":{"spdx_id":if licensed { "MIT" } else { "NOASSERTION" }}});
    let checked = checked_github_fixture(
        &item.repo,
        &serde_json::to_vec(&release).unwrap(),
        &serde_json::to_vec(&license).unwrap(),
    )
    .unwrap();
    Reply::new(
        SourceScope::new(item),
        Ok(ForegroundRelease::ordinary(checked)),
    )
}

#[test]
fn licensed_current_reply_exposes_display_facts_not_a_download() {
    let item = app("qa/project");
    let result = reply(
        &item,
        true,
        &[
            "Demo-arm64-setup.exe",
            "Demo-other-arm64.msi",
            "Demo-x64-setup.exe",
        ],
    );
    let card = inspect(&item, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(card.name, "Demo App");
    assert_eq!(card.source, "GitHub");
    assert_eq!(card.latest, "Latest: v9.8.7");
    assert_eq!(card.recorded, "Recorded version: Not recorded");
    assert_eq!(card.release_date, "Release date: Dec 21, 2026");
    assert_eq!(card.notes, "Offline fixture summary.");
    assert_eq!(card.primary, Primary::Candidate);
    assert_eq!(card.packages[0].filename, "Demo-x64-setup.exe");
    assert_eq!(card.packages[0].assessment, "native candidate");
    assert_eq!(card.packages[1].architecture, "ARM64");
    assert_eq!(card.more_packages, 1);
}

#[test]
fn stale_and_same_name_replies_never_transfer_package_facts() {
    let item = app("qa/project");
    let result = reply(&item, true, &["Demo-x64-setup.exe"]);
    let mut other = app("other/project");
    let wrong = inspect(&other, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(wrong.latest, "Latest: Check again");
    assert_eq!(wrong.primary, Primary::Off);
    assert!(wrong.packages.is_empty());
    other = item.clone();
    other.options.include_prereleases = true;
    assert!(
        inspect(&other, Some(&result), &device(), None, SystemTime::now())
            .packages
            .is_empty()
    );
    assert_eq!(
        inspect(&item, None, &device(), None, SystemTime::now()).latest,
        "Latest: Not checked"
    );
}

#[test]
fn license_skip_and_age_holds_leave_package_facts_unavailable() {
    let mut item = app("qa/project");
    let now = SystemTime::now();
    let unlicensed = reply(&item, false, &["Demo-x64-setup.exe"]);
    let hidden = inspect(&item, Some(&unlicensed), &device(), None, now);
    assert!(hidden.notes.contains("unverified") && hidden.packages.is_empty());
    assert_eq!(hidden.primary, Primary::Off);
    let licensed = reply(&item, true, &["Demo-x64-setup.exe"]);
    item.skipped_tag = Some("v9.8.7".into());
    let skipped = inspect(&item, Some(&licensed), &device(), None, now);
    assert!(skipped.notes.contains("skipped") && skipped.packages.is_empty());
    item.skipped_tag = None;
    let mut prefs = Preferences::default();
    prefs.set_default(7).unwrap();
    let held = inspect(
        &item,
        Some(&licensed),
        &device(),
        Some(&Arc::new(prefs)),
        now,
    );
    assert!(held.notes.contains("no longer current") && held.packages.is_empty());
    assert_eq!(held.primary, Primary::Off);
    assert!(
        inspect(&item, Some(&licensed), &device(), None, now)
            .packages
            .is_empty(),
        "expired ordinary result must not revive"
    );
}

#[test]
fn multiple_native_candidates_never_become_an_automatic_choice() {
    let item = app("qa/project");
    let result = reply(&item, true, &["Demo-x64-setup.exe", "Demo-x64.msi"]);
    let card = inspect(&item, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(card.primary, Primary::ReviewOnly);
    assert_eq!(card.packages.len(), 2);
}

#[test]
fn tracked_tags_and_track_only_are_informational() {
    let mut item = app("qa/project");
    item.recorded_tag = Some("v9.8.6".into());
    item.track_only = true;
    let result = reply(&item, true, &["Demo-x64-setup.exe"]);
    let card = inspect(&item, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(card.recorded, "Recorded version: v9.8.6");
    assert_eq!(card.primary, Primary::Off);
    assert!(card.packages.is_empty());
    item.track_only = false;
    item.options.track_tags = true;
    let result = reply(&item, true, &["Demo-x64-setup.exe"]);
    let card = inspect(&item, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(card.latest, "Selected tag: v9.8.7");
    assert_eq!(card.primary, Primary::Off);
    assert!(card.packages.is_empty());
}

#[test]
fn internal_source_error_is_not_returned_as_a_label() {
    let item = app("qa/project");
    let result = Reply::new(
        SourceScope::new(&item),
        Err("internal fixture detail".into()),
    );
    let card = inspect(&item, Some(&result), &device(), None, SystemTime::now());
    assert_eq!(card.latest, "Latest: Check unsuccessful");
    assert!(!card.notes.contains("internal fixture detail"));
    assert_eq!(card.primary, Primary::Off);
}

fn frame(tracked: &[Tracked], filter: &str) -> Frame {
    Frame::build(
        tracked,
        filter,
        Settings {
            sort: Sort::Added,
            ..Default::default()
        },
        &Collapsed::default(),
        |_| Default::default(),
    )
    .unwrap()
}

#[test]
fn late_foreground_worker_reply_never_crosses_selection_or_restores_the_old_card() {
    let mut a = app("qa/project-a");
    a.recorded_tag = Some("vA".into());
    let mut b = app("qa/project-b");
    b.recorded_tag = Some("vB".into());
    let initial = vec![a.clone(), b.clone()];
    let first = frame(&initial, "");
    let hit_a = first.hit(0).unwrap();
    let mut detail = Detail::default();
    assert!(detail.select(&first, &hit_a, &initial));
    let check_a = detail.start(&first, &initial).unwrap();
    let now = SystemTime::now();
    let pending = detail.card(&first, &initial, &device(), None, now).unwrap();
    assert_eq!(pending.latest, "Latest: Checking");
    assert_eq!(pending.primary, Primary::Off);

    let reordered = vec![b.clone(), a.clone()];
    let latest = frame(&reordered, "");
    assert!(!detail.select(&latest, &hit_a, &reordered));
    assert!(detail.select(&latest, &latest.hit(0).unwrap(), &reordered));
    let check_b = detail.start(&latest, &reordered).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let a_for_thread = a.clone();
    std::thread::spawn(move || {
        tx.send((check_a, reply(&a_for_thread, true, &["AppA-x64-setup.exe"])))
            .unwrap()
    })
    .join()
    .unwrap();
    let (ticket, late) = rx.recv().unwrap();
    assert!(!detail.finish(&latest, &reordered, &ticket, late));
    let still_b = detail
        .card(&latest, &reordered, &device(), None, now)
        .unwrap();
    assert_eq!(still_b.recorded, "Recorded version: vB");
    assert!(still_b.packages.is_empty());
    assert!(!detail.finish(
        &latest,
        &reordered,
        &check_b,
        reply(&a, true, &["AppA-x64-setup.exe"])
    ));
    assert!(detail.finish(
        &latest,
        &reordered,
        &check_b,
        reply(&b, true, &["AppB-x64-setup.exe"])
    ));
    let confirmed = detail
        .card(&latest, &reordered, &device(), None, now)
        .unwrap();
    assert_eq!(confirmed.packages[0].filename, "AppB-x64-setup.exe");
    assert!(detail.select(&latest, &latest.hit(1).unwrap(), &reordered));
    let back_on_a = detail
        .card(&latest, &reordered, &device(), None, now)
        .unwrap();
    assert_eq!(back_on_a.recorded, "Recorded version: vA");
    assert_eq!(back_on_a.latest, "Latest: Not checked");
    assert!(back_on_a.packages.is_empty());
}

#[test]
fn newer_check_wins_even_for_same_source_and_expiration_cannot_revive() {
    let mut item = app("qa/project");
    let shown = frame(std::slice::from_ref(&item), "");
    let mut detail = Detail::default();
    let initial = std::slice::from_ref(&item);
    assert!(detail.select(&shown, &shown.hit(0).unwrap(), initial));
    let old = detail.start(&shown, initial).unwrap();
    let new = detail.start(&shown, initial).unwrap();
    assert!(detail.finish(
        &shown,
        initial,
        &new,
        reply(&item, true, &["New-x64-setup.exe"])
    ));
    assert!(!detail.finish(
        &shown,
        initial,
        &old,
        reply(&item, true, &["Old-x64-setup.exe"])
    ));
    assert!(!detail.finish(
        &shown,
        initial,
        &new,
        reply(&item, true, &["Repeated-x64-setup.exe"])
    ));
    let now = SystemTime::now();
    assert_eq!(
        detail
            .card(&shown, initial, &device(), None, now)
            .unwrap()
            .packages[0]
            .filename,
        "New-x64-setup.exe"
    );

    item.options.include_prereleases = true;
    let changed = std::slice::from_ref(&item);
    assert!(
        detail
            .card(&frame(changed, ""), changed, &device(), None, now)
            .unwrap()
            .packages
            .is_empty()
    );
    item.options.include_prereleases = false;
    let restored = std::slice::from_ref(&item);
    assert!(!detail.finish(
        &shown,
        restored,
        &new,
        reply(&item, true, &["New-x64-setup.exe"])
    ));
    assert_eq!(
        detail
            .card(&shown, restored, &device(), None, now)
            .unwrap()
            .latest,
        "Latest: Not checked"
    );

    let pending = detail.start(&shown, restored).unwrap();
    let hidden = frame(restored, "no match");
    assert!(
        detail
            .card(&hidden, restored, &device(), None, now)
            .is_none()
    );
    assert!(!detail.finish(
        &shown,
        restored,
        &pending,
        reply(&item, true, &["New-x64-setup.exe"])
    ));
}
