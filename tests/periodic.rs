use obtainium_windows::{
    Repo, Tracked,
    background::scan,
    periodic::{
        BatchOutcome, Conditions, Decision, LastBatch, Network, Preferences, Receipts, alerts,
        decide, rotation,
    },
};

fn row(project: &str) -> Tracked {
    serde_json::from_value(
        serde_json::json!({"repo": Repo::parse(project).unwrap(), "recorded_tag": "1"}),
    )
    .unwrap()
}

fn opt_in() -> Preferences {
    Preferences {
        interval_minutes: Some(360),
        unmetered_only: true,
        plugged_in_only: true,
        notify: true,
    }
}

fn connected() -> Conditions {
    Conditions {
        network: Network::Unmetered,
        plugged_in: Some(true),
        check_in_progress: false,
    }
}

#[test]
fn scheduled_checks_require_opt_in_known_connection_and_configured_guards() {
    let prefs = opt_in();
    let mut conditions = connected();
    assert_eq!(
        decide(Preferences::default(), conditions, 0, None),
        Decision::Disabled
    );
    assert_eq!(
        decide(
            Preferences {
                interval_minutes: Some(14),
                ..prefs
            },
            conditions,
            0,
            None
        ),
        Decision::InvalidCadence
    );
    assert_eq!(decide(prefs, conditions, 0, None), Decision::Run);
    conditions.check_in_progress = true;
    assert_eq!(decide(prefs, conditions, 0, None), Decision::Busy);
    conditions.check_in_progress = false;
    conditions.network = Network::OfflineOrUnknown;
    assert_eq!(decide(prefs, conditions, 0, None), Decision::Offline);
    conditions.network = Network::MeteredOrUnknownCost;
    assert_eq!(decide(prefs, conditions, 0, None), Decision::NeedUnmetered);
    conditions.network = Network::Unmetered;
    conditions.plugged_in = None;
    assert_eq!(decide(prefs, conditions, 0, None), Decision::NeedPower);
    assert_eq!(
        decide(
            Preferences {
                plugged_in_only: false,
                ..prefs
            },
            conditions,
            0,
            None
        ),
        Decision::Run
    );
}

#[test]
fn cadence_respects_clock_reversal_batch_continuation_and_publisher_backoff() {
    let prefs = opt_in();
    let last = |outcome| {
        Some(LastBatch {
            finished_at: 300,
            outcome,
        })
    };
    let check = |t, outcome| decide(prefs, connected(), t, last(outcome));
    assert_eq!(check(299, BatchOutcome::Complete), Decision::ClockChanged);
    assert_eq!(
        check(301, BatchOutcome::Complete),
        Decision::NotDueUntil(21900)
    );
    assert_eq!(check(21900, BatchOutcome::Complete), Decision::Run);
    assert_eq!(
        check(1199, BatchOutcome::MoreRows),
        Decision::NotDueUntil(1200)
    );
    assert_eq!(check(1200, BatchOutcome::MoreRows), Decision::Run);
    for (consecutive, delay) in [(1, 900), (3, 3600), (255, 14400)] {
        assert_eq!(
            check(
                301,
                BatchOutcome::TemporarilyFailed {
                    consecutive,
                    retry_after_seconds: None
                }
            ),
            Decision::NotDueUntil(300 + delay)
        );
    }
    assert_eq!(
        check(
            301,
            BatchOutcome::TemporarilyFailed {
                consecutive: 1,
                retry_after_seconds: Some(7200)
            }
        ),
        Decision::NotDueUntil(7500)
    );
}

#[test]
fn bounded_batches_reach_the_tail_after_a_reorder_and_removed_cursor() {
    let mut rows: Vec<_> = (0..205)
        .rev()
        .map(|n| row(&format!("a/app-{n:03}")))
        .collect();
    rows[0].exclude_from_background = true;
    let batch = rotation(&rows, None);
    assert_eq!(batch.sources.len(), 200);
    assert_eq!(batch.remaining_after_batch, 4);
    assert_eq!(batch.sources[0].repo.project(), "a/app-000");
    let after = batch.sources.last().unwrap().repo.key();
    rows.retain(|row| row.repo.key() != after);
    rows.reverse();
    let tail = rotation(&rows, Some(&after));
    assert_eq!(tail.sources.len(), 4);
    assert_eq!(tail.sources[0].repo.project(), "a/app-200");
    assert_eq!(tail.sources[3].repo.project(), "a/app-203");
    assert_eq!(tail.remaining_after_batch, 0);
    let interrupted = rotation(&rows, Some("a/app-003"));
    assert_eq!(interrupted.sources[0].repo.project(), "a/app-004");
    assert!(rotation(&rows, Some("a/app-203")).sources.is_empty());
}

#[test]
fn only_fresh_applicable_changes_form_separate_groups_and_accepted_groups_dedupe() {
    let prefs = opt_in();
    let mut rows = vec![
        row("a/normal"),
        row("a/tracked"),
        row("a/moved"),
        row("a/skipped"),
        row("a/unknown"),
        row("a/removed"),
        row("a/excluded"),
    ];
    rows[1].track_only = true;
    rows[3].skipped_tag = Some("2".into());
    rows[4].recorded_tag = None;
    let fixture = scan(&rows, |_| Ok("2".into()));
    rows[2].options.track_tags = true;
    rows.remove(5);
    rows[5].exclude_from_background = true;
    let mut receipts = Receipts::default();
    let t = fixture.checked_at;
    let mut groups = alerts(prefs, &fixture, t, &rows, &receipts);
    assert_eq!(
        groups
            .iter()
            .map(|g| (g.track_only, g.count()))
            .collect::<Vec<_>>(),
        [(false, 1), (true, 1)]
    );
    assert!(
        alerts(
            Preferences {
                notify: false,
                ..prefs
            },
            &fixture,
            t,
            &rows,
            &receipts
        )
        .is_empty()
    );
    assert!(
        alerts(
            Preferences {
                interval_minutes: None,
                ..prefs
            },
            &fixture,
            t,
            &rows,
            &receipts
        )
        .is_empty()
    );
    assert!(alerts(prefs, &fixture, t + 901, &rows, &receipts).is_empty());
    assert!(alerts(prefs, &fixture, t - 1, &rows, &receipts).is_empty());
    groups.remove(0).acknowledge(&mut receipts);
    let pending = alerts(prefs, &fixture, t, &rows, &receipts);
    assert_eq!(pending.len(), 1);
    assert!(pending[0].track_only);
    let mut malformed = fixture.clone();
    malformed.results.push(fixture.results[0].clone());
    assert!(alerts(prefs, &malformed, t, &rows, &receipts).is_empty());
    rows.retain(|item| item.repo.project() != "a/normal");
    receipts.prune(&rows);
    rows.push(row("a/normal"));
    assert_eq!(alerts(prefs, &fixture, t, &rows, &receipts).len(), 2);
}
