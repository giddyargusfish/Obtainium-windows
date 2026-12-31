mod common;
use obtainium_windows::{
    Repo, Tracked,
    age_batch::{Hold, manual_with_input},
    age_preferences::Preferences,
    periodic::{
        self, Network, Receipts,
        runner::{AgeStatus, Context, run_with_age_input},
    },
    source_policy::GitHubMetadata,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

// Authored data only. The URL fields are parsed as metadata; nothing opens them.
fn app(key: &str) -> Tracked {
    serde_json::from_value(json!({"repo": Repo::parse(key).unwrap(), "recorded_tag": "1"})).unwrap()
}
fn time() -> u64 {
    chrono::DateTime::parse_from_rfc3339("2026-09-25T18:00:00Z")
        .unwrap()
        .timestamp() as u64
}
fn release(tag: &str, published: Option<&str>) -> Value {
    json!({"tag_name": tag, "name": tag, "published_at": published, "created_at":"2013-03-06T07:00:00Z", "draft": false, "prerelease": false, "assets": []})
}
fn response(app: &Tracked, request: GitHubMetadata) -> Result<Vec<u8>, String> {
    let key = app.repo.key();
    let old = Some("2026-09-24T18:00:00Z");
    let young = Some("2026-09-25T16:00:00Z");
    let latest = match key.as_str() {
        "qa/young" | "qa/history" => release("2", young),
        "qa/unknown" => release("2", None),
        _ => release("2", old),
    };
    let body = match request {
        GitHubMetadata::LatestRelease => latest,
        GitHubMetadata::FirstReleasePage if key == "qa/history" => {
            json!([latest, release("older", old)])
        }
        GitHubMetadata::FirstReleasePage if key == "qa/young" => json!([latest]),
        GitHubMetadata::ExactTagLicense(_) => {
            assert!(!matches!(
                key.as_str(),
                "qa/young" | "qa/history" | "qa/skip" | "qa/track"
            ));
            let tag = if key == "qa/license" { "other" } else { "2" };
            json!({"path": "LICENSE", "html_url": format!("https://github.com/{key}/blob/refs/tags/{tag}/LICENSE"), "license": {"spdx_id": "MIT"}})
        }
        _ => panic!("unexpected fixture request"),
    };
    Ok(serde_json::to_vec(&body).unwrap())
}

fn preference() -> Preferences {
    let mut prefs = Preferences::default();
    prefs.set_default(1).unwrap();
    prefs
}

#[test]
fn manual_report_projects_only_proven_age_and_honors_explicit_off() {
    let mut rows = [
        app("qa/old"),
        app("qa/young"),
        app("qa/history"),
        app("qa/unknown"),
        app("qa/license"),
        app("qa/skip"),
        app("qa/track"),
        app("https://codeberg.org/qa/unsupported"),
        app("qa/off"),
    ];
    rows[5].skipped_tag = Some("2".into());
    rows[6].track_only = true;
    let mut prefs = preference();
    prefs.set_override(&rows[8].repo, Some(0)).unwrap();
    let prefs = Arc::new(prefs);
    let at = time();
    let batch = manual_with_input(
        &rows,
        Arc::clone(&prefs),
        at,
        || true,
        |row| {
            assert_eq!(row.repo.key(), "qa/off");
            Ok("3".into())
        },
        response,
    );
    for (row, hold) in rows[1..8].iter().zip([
        Hold::TooYoung,
        Hold::Historical,
        Hold::UnknownPublication,
        Hold::UnverifiedLicense,
        Hold::Skipped,
        Hold::TrackingOnly,
        Hold::Unsupported,
    ]) {
        assert_eq!(batch.hold_for(row, Some(&prefs), at), Some(hold));
    }
    let stats = batch.summary(&rows, Some(&prefs), at);
    assert_eq!(stats.checks.changed_review, 2);
    assert_eq!(stats.checks.changed_track_only, 0);
    assert_eq!(stats.checks.errors, 0);
    assert_eq!(stats.held, 7);
    let text = batch.report(&rows, Some(&prefs), at + 86_400);
    assert!(!text.contains("Changed tag: older"));
    assert!(text.contains("minimum age was not verified"));
    assert!(
        batch
            .alerts(
                context(at).prefs,
                &rows,
                Some(&prefs),
                at + 86_400,
                &Receipts::default()
            )
            .is_empty()
    );
    // Crossing the waiting threshold does not turn an old result into a suggestion.
    assert_eq!(
        batch
            .summary(&rows, Some(&prefs), at + 86_400)
            .checks
            .changed_review,
        2
    );
}

#[test]
fn old_results_cannot_return_after_clock_profile_or_source_changes() {
    let original = [app("qa/old")];
    let prefs = Arc::new(preference());
    let at = time();
    let run = || {
        manual_with_input(
            &original,
            Arc::clone(&prefs),
            at,
            || true,
            |_| panic!("nonzero age"),
            response,
        )
    };
    let batch = run();
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at + 2)
            .checks
            .changed_review,
        1
    );
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at + 1)
            .checks
            .changed_review,
        0
    );
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at + 3)
            .checks
            .changed_review,
        0
    );
    let batch = run();
    assert_eq!(
        batch
            .summary(&original, Some(&Arc::new((*prefs).clone())), at)
            .checks
            .obsolete,
        1
    );
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at)
            .checks
            .changed_review,
        0
    );
    let batch = run();
    let mut changed = original.clone();
    changed[0].skipped_tag = Some("2".into());
    assert_eq!(batch.summary(&changed, Some(&prefs), at).checks.obsolete, 1);
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at)
            .checks
            .changed_review,
        0
    );
    let batch = run();
    assert_eq!(batch.summary(&original, None, at).checks.obsolete, 1);
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at)
            .checks
            .changed_review,
        0
    );
    let batch = run();
    assert_eq!(batch.summary(&[], Some(&prefs), at).checks.obsolete, 1);
    assert_eq!(
        batch
            .summary(&original, Some(&prefs), at)
            .checks
            .changed_review,
        0
    );
}

fn context(at: u64) -> Context {
    Context {
        prefs: periodic::Preferences {
            interval_minutes: Some(60),
            unmetered_only: true,
            plugged_in_only: false,
            notify: true,
        },
        conditions: periodic::Conditions {
            network: Network::Unmetered,
            plugged_in: None,
            check_in_progress: false,
        },
        unix_seconds: at,
        monotonic: Duration::ZERO,
    }
}

#[test]
fn automatic_age_alert_uses_completed_current_batch_and_last_guard() {
    let rows = [
        app("qa/old"),
        app("qa/young"),
        app("qa/unknown"),
        app("https://codeberg.org/qa/unsupported"),
    ];
    let prefs = Arc::new(preference());
    let at = time();
    for revoke_at_finish in [false, true] {
        let folder = std::env::temp_dir().join(format!(
            "obtainium-age-batch-{}-{revoke_at_finish}",
            common::run_id()
        ));
        std::fs::create_dir(&folder).unwrap();
        let mut sample = 0;
        let result = run_with_age_input(
            &folder,
            &rows,
            Arc::clone(&prefs),
            || {
                sample += 1;
                let mut current = context(at);
                if revoke_at_finish && sample == rows.len() + 2 {
                    current.prefs.notify = false;
                }
                current
            },
            |_| panic!("nonzero age"),
            response,
        )
        .unwrap();
        assert!(folder.join("periodic-progress.json").is_file());
        assert!(!folder.join("background.json").exists());
        std::fs::remove_dir_all(folder).unwrap();
        let AgeStatus::Finished { batch, .. } = result else {
            panic!("batch did not finish");
        };
        let mut receipts = Receipts::default();
        let alerts = batch.alerts(context(at).prefs, &rows, Some(&prefs), at, &receipts);
        if revoke_at_finish {
            assert!(alerts.is_empty());
        } else {
            assert_eq!(alerts.len(), 1);
            assert_eq!(alerts[0].count(), 1);
            for group in alerts {
                group.acknowledge(&mut receipts);
            }
            assert!(
                batch
                    .alerts(context(at).prefs, &rows, Some(&prefs), at, &receipts)
                    .is_empty()
            );
        }
        assert!(
            batch
                .alerts(context(at).prefs, &rows, None, at, &Receipts::default())
                .is_empty()
        );
        assert!(
            batch
                .alerts(
                    context(at).prefs,
                    &rows,
                    Some(&prefs),
                    at,
                    &Receipts::default()
                )
                .is_empty()
        );
    }
}
