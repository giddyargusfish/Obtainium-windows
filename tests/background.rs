mod common;
use obtainium_windows::{
    Repo, Tracked,
    background::{differences, scan},
};

fn item(project: &str) -> Tracked {
    serde_json::from_value(
        serde_json::json!({"repo":Repo::parse(project).unwrap(), "recorded_tag":"1"}),
    )
    .unwrap()
}

#[test]
fn checks_respect_background_excludes_and_only_report_unskipped_known_baselines() {
    let mut tracked = vec![
        item("a/update"),
        item("a/skip"),
        item("a/excluded"),
        item("a/baseline-missing"),
        item("a/error"),
    ];
    tracked[1].skipped_tag = Some("2".into());
    tracked[2].exclude_from_background = true;
    tracked[3].recorded_tag = None;
    let mut visited = vec![];
    let snapshot = scan(&tracked, |app| {
        let repo = &app.repo;
        visited.push(repo.key());
        if repo.key() == "a/error" {
            Err("rate limit".into())
        } else {
            Ok("2".into())
        }
    });
    assert_eq!(
        visited,
        ["a/update", "a/skip", "a/baseline-missing", "a/error"]
    );
    assert_eq!(differences(&snapshot, &tracked), 1);
    assert_eq!(snapshot.results[3].error.as_deref(), Some("rate limit"));
}

#[test]
fn report_distinguishes_track_only_errors_and_results_for_old_filters() {
    let mut apps = vec![
        item("a/changed"),
        item("a/track"),
        item("a/stale"),
        item("a/error"),
        item("a/same"),
        item("a/unlinked"),
    ];
    apps[1].track_only = true;
    apps[5].recorded_tag = None;
    let snapshot = scan(&apps, |app| match app.repo.project().as_str() {
        "a/error" => Err("source unavailable\u{202e}\nretry later".into()),
        "a/same" => Ok("1".into()),
        _ => Ok("2".into()),
    });
    apps[2].options.include_prereleases = true;
    let report = obtainium_windows::background::summary(&snapshot, &apps);
    assert_eq!(report.changed_review, 1);
    assert_eq!(report.changed_track_only, 1);
    assert_eq!(report.obsolete, 1);
    assert_eq!(report.errors, 1);
    assert_eq!(report.unchanged, 1);
    assert_eq!(report.no_baseline, 1);
    let message =
        obtainium_windows::background::report(&snapshot, &apps, snapshot.checked_at + 120);
    assert!(message.contains("Last saved check: 2 min ago"));
    assert!(message.contains("source unavailable retry later"));
    assert!(message.contains("a/stale\nNot used:"));
    let mut stale = snapshot.clone();
    stale.results[0].release_options = None;
    assert_eq!(differences(&stale, &apps), 1);
}

#[test]
fn time_budget_reports_which_work_was_omitted_and_does_not_run_it() {
    let apps = vec![item("a/one"), item("a/two"), item("a/three")];
    let mut budget = 2;
    let snapshot = obtainium_windows::background::scan_until(
        &apps,
        |app| {
            assert_ne!(app.repo.project(), "a/three");
            Ok("2".into())
        },
        || {
            budget -= 1;
            budget >= 0
        },
    );
    assert_eq!(snapshot.results.len(), 2);
    assert_eq!(snapshot.omitted_for_time, 1);
    assert_eq!(snapshot.omitted_for_limit, 0);
}

#[test]
fn headless_check_with_only_excluded_apps_is_read_only_outside_its_report() {
    let folder = std::env::temp_dir().join(format!("obtainium-bg-report-{}", common::run_id()));
    let native = folder.join("apps.json");
    let mut fixture = item("test/never-query");
    fixture.exclude_from_background = true;
    obtainium_windows::save(&native, &[fixture]).unwrap();
    let previous = std::fs::read(&native).unwrap();
    let result = obtainium_windows::background::run_headless(&folder).unwrap();
    assert!(result.results.is_empty());
    assert_eq!(
        obtainium_windows::background::read_snapshot(&folder),
        Some(result)
    );
    assert_eq!(std::fs::read(&native).unwrap(), previous);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn duplicate_or_incomplete_local_snapshots_are_not_used_to_suggest_updates() {
    let folder =
        std::env::temp_dir().join(format!("obtainium-invalid-report-{}", common::run_id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("background.json");
    let mut snapshot = scan(&[item("a/one")], |_| Ok("2".into()));
    snapshot.results.push(snapshot.results[0].clone());
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert!(obtainium_windows::background::read_snapshot(&folder).is_none());
    snapshot.results.pop();
    snapshot.results[0].error = Some("bad".into());
    std::fs::write(&path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert!(obtainium_windows::background::read_snapshot(&folder).is_none());
    std::fs::remove_dir_all(folder).unwrap();
}
