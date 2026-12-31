mod common;
use obtainium_windows::{
    Repo, Tracked,
    periodic::{
        BatchOutcome, Conditions, Decision, Network, Preferences,
        journal::Journal,
        runner::{Context, Probe, Status, run},
    },
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "obtainium-periodic-runner-{}-{}",
            common::run_id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn journal(&self) -> Journal {
        Journal::read(&self.0).unwrap().unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn row(source: &str) -> Tracked {
    serde_json::from_value(
        serde_json::json!({"repo": Repo::parse(source).unwrap(), "recorded_tag": "1"}),
    )
    .unwrap()
}
fn time(unix_seconds: u64, elapsed: u64) -> Context {
    Context {
        prefs: Preferences {
            interval_minutes: Some(360),
            unmetered_only: true,
            plugged_in_only: true,
            notify: false,
        },
        conditions: Conditions {
            network: Network::Unmetered,
            plugged_in: Some(true),
            check_in_progress: false,
        },
        unix_seconds,
        monotonic: Duration::from_secs(elapsed),
    }
}
fn tag(_: &Tracked) -> Probe {
    Probe::Tag("2".into())
}

#[test]
fn disabled_ineligible_duplicate_corrupt_and_failed_start_do_not_probe() {
    let temp = Temp::new();
    let never = |_: &Tracked| -> Probe { panic!("must not probe") };
    let mut revoked = time(100, 0);
    revoked.prefs = Preferences::default();
    assert_eq!(
        run(&temp.0, &[row("a/main")], || revoked, never).unwrap(),
        Status::Blocked(Decision::Disabled)
    );
    let mut excluded = row("a/main");
    excluded.exclude_from_background = true;
    assert_eq!(
        run(&temp.0, &[excluded], || time(100, 0), never).unwrap(),
        Status::NoEligibleRows
    );
    assert!(
        run(
            &temp.0,
            &[row("a/main"), row("a/main")],
            || time(100, 0),
            never
        )
        .is_err()
    );
    assert!(Journal::read(&temp.0).unwrap().is_none());
    let journal = temp.0.join("periodic-progress.json");
    fs::write(&journal, b"not a journal").unwrap();
    assert!(run(&temp.0, &[row("a/main")], || time(100, 0), never).is_err());
    assert_eq!(fs::read(journal).unwrap(), b"not a journal");
    let file_as_dir = temp.0.join("file");
    fs::write(&file_as_dir, b"not a directory").unwrap();
    assert!(run(&file_as_dir, &[row("a/main")], || time(100, 0), never).is_err());
}

#[test]
fn bounded_batch_persists_before_probing_and_resumes_after_removed_cursor() {
    let temp = Temp::new();
    fs::write(temp.0.join("background.json"), b"manual original").unwrap();
    fs::write(temp.0.join("apps.json"), b"apps original").unwrap();
    let mut rows: Vec<_> = (0..205)
        .rev()
        .map(|n| row(&format!("a/app-{n:03}")))
        .collect();
    rows[0].exclude_from_background = true;
    let Status::Finished { outcome, snapshot } = run(
        &temp.0,
        &rows,
        || time(100, 0),
        |app| {
            assert_eq!(
                temp.journal()
                    .plan(time(100, 0).prefs, time(100, 0).conditions, 100),
                Decision::InterruptedBatch
            );
            tag(app)
        },
    )
    .unwrap() else {
        panic!("batch should run")
    };
    assert_eq!(outcome, BatchOutcome::MoreRows);
    assert_eq!(snapshot.results.len(), 200);
    assert_eq!(snapshot.omitted_for_limit, 4);
    assert_eq!(snapshot.omitted_for_time, 0);
    assert_eq!(temp.journal().after(), Some("a/app-199"));
    rows.retain(|app| app.repo.key() != "a/app-199");
    let mut looked_up = Vec::new();
    let Status::Finished { outcome, snapshot } = run(
        &temp.0,
        &rows,
        || time(1000, 0),
        |app| {
            looked_up.push(app.repo.key());
            tag(app)
        },
    )
    .unwrap() else {
        panic!("tail should run")
    };
    assert_eq!(
        looked_up,
        ["a/app-200", "a/app-201", "a/app-202", "a/app-203"]
    );
    assert_eq!(outcome, BatchOutcome::Complete);
    assert_eq!(snapshot.results.len(), 4);
    assert_eq!(temp.journal().after(), None);
    assert_eq!(
        fs::read(temp.0.join("background.json")).unwrap(),
        b"manual original"
    );
    assert_eq!(
        fs::read(temp.0.join("apps.json")).unwrap(),
        b"apps original"
    );
}

#[test]
fn per_source_rechecks_stop_on_budget_or_new_restrictions() {
    let rows = [row("a/one"), row("a/two")];
    for budget in [true, false] {
        let temp = Temp::new();
        let mut queried = Vec::new();
        let mut n = 0;
        let sample = || {
            n += 1;
            if n >= 3 && budget {
                return time(340, 240);
            }
            let mut current = time(100, 0);
            if n >= 3 {
                current.prefs.interval_minutes = None;
            }
            current
        };
        let Status::Finished { outcome, snapshot } = run(&temp.0, &rows, sample, |app| {
            queried.push(app.repo.key());
            tag(app)
        })
        .unwrap() else {
            panic!("first source should finish")
        };
        assert_eq!(queried, ["a/one"]);
        assert_eq!(outcome, BatchOutcome::MoreRows);
        assert_eq!(snapshot.omitted_for_time, 1);
        assert_eq!(temp.journal().after(), Some("a/one"));
    }
    let temp = Temp::new();
    let mut calls = 0;
    let result = run(
        &temp.0,
        &rows,
        || {
            calls += 1;
            let mut current = time(100, 0);
            if calls > 1 {
                current.conditions.network = Network::OfflineOrUnknown;
            }
            current
        },
        |_| panic!("fresh guard must stop first source"),
    )
    .unwrap();
    assert!(
        matches!(result, Status::Finished { outcome: BatchOutcome::TemporarilyFailed { consecutive: 1, retry_after_seconds: None }, snapshot } if snapshot.results.is_empty())
    );
}

#[test]
fn typed_retry_holds_same_source_and_observes_a_trusted_delay() {
    let temp = Temp::new();
    let rows = [row("a/one"), row("a/two"), row("a/zzz")];
    let Status::Finished { outcome, snapshot } = run(
        &temp.0,
        &rows,
        || time(100, 0),
        |app| match app.repo.key().as_str() {
            "a/one" => {
                Probe::SourceError("This is definitive. No timing comes from this string.".into())
            }
            "a/two" => Probe::Temporary {
                retry_after_seconds: Some(4000),
            },
            _ => panic!("worker must stop at a temporary deferral"),
        },
    )
    .unwrap() else {
        panic!("batch should report after persisting the retry")
    };
    assert_eq!(snapshot.results.len(), 2);
    assert!(snapshot.results.iter().all(|r| r.tag.is_none()));
    assert_eq!(
        outcome,
        BatchOutcome::TemporarilyFailed {
            consecutive: 1,
            retry_after_seconds: Some(4000)
        }
    );
    assert_eq!(temp.journal().after(), Some("a/one"));
    assert_eq!(
        run(&temp.0, &rows, || time(4099, 0), |_| panic!("too early")).unwrap(),
        Status::Blocked(Decision::NotDueUntil(4100))
    );
    let Status::Finished { outcome, snapshot } = run(
        &temp.0,
        &rows,
        || time(4100, 0),
        |app| {
            assert_eq!(app.repo.key(), "a/two");
            Probe::Temporary {
                retry_after_seconds: None,
            }
        },
    )
    .unwrap() else {
        panic!("due retry should run")
    };
    assert_eq!(snapshot.results.len(), 1);
    assert_eq!(
        outcome,
        BatchOutcome::TemporarilyFailed {
            consecutive: 2,
            retry_after_seconds: None
        }
    );
    assert_eq!(temp.journal().after(), Some("a/one"));
    assert_eq!(
        run(&temp.0, &rows, || time(5899, 0), |_| panic!("backoff")).unwrap(),
        Status::Blocked(Decision::NotDueUntil(5900))
    );
}

#[test]
fn failed_finish_or_mid_batch_clock_reversal_exposes_no_completed_snapshot() {
    for failed_write in [true, false] {
        let temp = Temp::new();
        let rows = [row("a/one")];
        let mut calls = 0;
        let status = run(
            &temp.0,
            &rows,
            || {
                calls += 1;
                time(if failed_write || calls < 3 { 100 } else { 99 }, 0)
            },
            |_| {
                if failed_write {
                    for n in 0..16 {
                        let name = format!(".obtainium.config.{}.{}.tmp", std::process::id(), n);
                        fs::write(temp.0.join(name), b"occupied fixture").unwrap();
                    }
                }
                Probe::Tag("2".into())
            },
        );
        assert!(status.is_err());
        assert_eq!(
            run(
                &temp.0,
                &rows,
                || time(2000, 0),
                |_| panic!("must not retry uncertain work")
            )
            .unwrap(),
            Status::Blocked(Decision::InterruptedBatch)
        );
    }
}
