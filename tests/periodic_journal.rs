mod common;
use obtainium_windows::{
    Repo, Tracked,
    background::scan,
    periodic::{
        BatchOutcome, Conditions, Decision, Network, Preferences, alerts, journal::Journal,
        rotation,
    },
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let local = std::env::temp_dir().join(format!(
            "obtainium-periodic-journal-{}-{}",
            common::run_id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&local).unwrap();
        Self(local)
    }
    fn load(&self) -> Journal {
        Journal::read(&self.0).unwrap().unwrap()
    }
    fn backup(&self) -> PathBuf {
        self.0.join("periodic-progress.json")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn prefs() -> Preferences {
    Preferences {
        interval_minutes: Some(60),
        notify: true,
        ..Default::default()
    }
}
fn connected() -> Conditions {
    Conditions {
        network: Network::Unmetered,
        plugged_in: Some(true),
        check_in_progress: false,
    }
}
fn repo(project: &str) -> Repo {
    Repo::parse(project).unwrap()
}
fn row(project: &str) -> Tracked {
    serde_json::from_value(serde_json::json!({"repo": repo(project), "recorded_tag": "1"})).unwrap()
}

#[test]
fn cursor_cadence_retry_and_complete_round_trip_without_changing_the_app_list() {
    let test = Fixture::new();
    for item in ["apps.json", "background.json", "check-preferences.json"] {
        fs::write(test.0.join(item), b"untouched fixture").unwrap();
    }
    assert!(Journal::read(&test.0).unwrap().is_none());
    assert!(!test.backup().exists());
    let mut journal = Journal::default();
    assert_eq!(
        journal.begin(Preferences::default(), connected(), 10),
        Err(Decision::Disabled)
    );
    journal.begin(prefs(), connected(), 100).unwrap();
    assert!(journal.finish(101, BatchOutcome::Complete, None).is_err());
    journal.write(&test.0).unwrap();
    assert!(journal.finish(99, BatchOutcome::Complete, None).is_err());
    assert!(journal.finish(101, BatchOutcome::MoreRows, None).is_err());
    journal
        .finish(102, BatchOutcome::MoreRows, Some(&repo("a/app-200")))
        .unwrap();
    journal.write(&test.0).unwrap();
    let mut journal = test.load();
    assert_eq!(journal.after(), Some("a/app-200"));
    assert_eq!(
        journal.plan(prefs(), connected(), 101),
        Decision::ClockChanged
    );
    assert_eq!(
        journal.plan(prefs(), connected(), 1001),
        Decision::NotDueUntil(1002)
    );
    let rows = [row("a/app-201"), row("a/app-199")];
    let remaining = rotation(&rows, journal.after());
    assert_eq!(remaining.sources.len(), 1);
    assert_eq!(remaining.sources[0].repo.key(), "a/app-201");
    journal.begin(prefs(), connected(), 1002).unwrap();
    assert!(journal.finish(1003, BatchOutcome::Complete, None).is_err());
    journal.write(&test.0).unwrap();
    assert!(
        journal
            .finish(1003, BatchOutcome::MoreRows, Some(&repo("a/app-199")))
            .is_err()
    );
    let failure = BatchOutcome::TemporarilyFailed {
        consecutive: 2,
        retry_after_seconds: Some(4000),
    };
    journal.finish(1004, failure, None).unwrap();
    journal.write(&test.0).unwrap();
    let mut journal = test.load();
    assert_eq!(journal.after(), Some("a/app-200"));
    assert_eq!(
        journal.plan(prefs(), connected(), 5003),
        Decision::NotDueUntil(5004)
    );
    journal.begin(prefs(), connected(), 5004).unwrap();
    journal.write(&test.0).unwrap();
    journal
        .finish(5005, BatchOutcome::Complete, Some(&repo("a/app-201")))
        .unwrap();
    journal.write(&test.0).unwrap();
    let saved = test.load();
    assert_eq!(saved.after(), None);
    assert_eq!(
        saved.plan(prefs(), connected(), 5006),
        Decision::NotDueUntil(8605)
    );
    for item in ["apps.json", "background.json", "check-preferences.json"] {
        assert_eq!(fs::read(test.0.join(item)).unwrap(), b"untouched fixture");
    }
}

#[test]
fn interrupted_batch_reloads_blocked_and_stale_writer_cannot_erase_the_marker() {
    let test = Fixture::new();
    let mut worker = Journal::default();
    worker.write(&test.0).unwrap();
    let mut stale = test.load();
    worker.begin(prefs(), connected(), 300).unwrap();
    worker.write(&test.0).unwrap();
    let marker = fs::read(test.backup()).unwrap();
    assert!(stale.write(&test.0).is_err());
    let mut restarted = test.load();
    assert_eq!(
        restarted.begin(prefs(), connected(), 5000),
        Err(Decision::InterruptedBatch)
    );
    assert_eq!(
        restarted.plan(Preferences::default(), connected(), 5000),
        Decision::Disabled
    );
    assert!(
        restarted
            .finish(5000, BatchOutcome::Complete, None)
            .is_err()
    );
    assert_eq!(fs::read(test.backup()).unwrap(), marker);
    worker.finish(301, BatchOutcome::Complete, None).unwrap();
    worker.write(&test.0).unwrap();
    assert_eq!(test.load().plan(prefs(), connected(), 3901), Decision::Run);
}

#[test]
fn only_accepted_groups_suppress_the_same_future_alert_after_reload() {
    let test = Fixture::new();
    let mut rows = [row("a/review"), row("a/track")];
    rows[1].track_only = true;
    let snapshot = scan(&rows, |_| Ok("2".into()));
    let mut journal = Journal::default();
    let pending = |state: &Journal| {
        alerts(
            prefs(),
            &snapshot,
            snapshot.checked_at,
            &rows,
            state.receipts(),
        )
    };
    let mut groups = pending(&journal);
    assert_eq!(groups.len(), 2);
    journal.acknowledge(groups.remove(0), &rows);
    journal.write(&test.0).unwrap();
    let remaining = pending(&test.load());
    assert_eq!(remaining.len(), 1);
    assert!(remaining[0].track_only);
    rows[0].options.package_filter = "new".into();
    let updated = scan(&rows, |_| Ok("2".into()));
    assert_eq!(
        alerts(
            prefs(),
            &updated,
            updated.checked_at,
            &rows,
            test.load().receipts()
        )
        .len(),
        2
    );
}

#[test]
fn invalid_newer_oversized_or_ambiguous_state_remains_on_disk() {
    let test = Fixture::new();
    let mut journal = Journal::default();
    let payload = |schema, active, checkpoint, accepted| {
        format!(r#"{{"schema":{schema},"revision":1,"active":{active},"checkpoint":{checkpoint},"accepted":{accepted}}}"#).into_bytes()
    };
    let idle = r#"{"state":"idle"}"#;
    let no_batch = r#"{"state":"no_batch"}"#;
    let receipt = r#"["a/app",{"tag":"2","baseline":"1","options":{},"track_only":false}]"#;
    let duplicate = format!("[{receipt},{receipt}]");
    for data in [
        b"{".to_vec(),
        payload(2, idle, no_batch, "[]"),
        payload(
            1,
            idle,
            r#"{"state":"more_rows","at":5,"after":"https://github.com/a/app"}"#,
            "[]",
        ),
        payload(
            1,
            r#"{"state":"started","at":4}"#,
            r#"{"state":"complete","at":5}"#,
            "[]",
        ),
        payload(
            1,
            idle,
            r#"{"state":"temporary_failure","at":5,"consecutive":0}"#,
            "[]",
        ),
        payload(
            1,
            idle,
            r#"{"state":"complete","at":5,"after":"a/app"}"#,
            "[]",
        ),
        payload(1, idle, no_batch, &duplicate),
        payload(
            1,
            idle,
            no_batch,
            r#"[["a/app",{"tag":"2","baseline":"2","options":{},"track_only":false}]]"#,
        ),
        vec![b' '; 2 * 1024 * 1024 + 1],
    ] {
        fs::write(test.backup(), &data).unwrap();
        assert!(Journal::read(&test.0).is_err());
        assert!(journal.write(&test.0).is_err());
        assert_eq!(fs::read(test.backup()).unwrap(), data);
    }
}
