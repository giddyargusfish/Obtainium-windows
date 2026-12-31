mod common;
use obtainium_windows::{
    Repo, Tracked,
    age_preferences::Preferences,
    github_metadata::{Failure, Response},
    github_window::{Authority, CheckError, Clock, Hold, Window, periodic_probe},
    periodic::{
        self, BatchOutcome, Conditions, Network,
        journal::Journal,
        runner::{Context, Status, run},
    },
    source_policy::AgeChecked,
};
use serde_json::{Value, json};
use std::{io::Cursor, sync::Arc, time::Duration};
use ureq::http::{HeaderMap, HeaderValue};

const START: u64 = 1_800_000_000;

fn app(name: &str) -> Tracked {
    serde_json::from_value(
        json!({"repo": Repo::parse(&format!("qa/{name}")).unwrap(), "recorded_tag": "1"}),
    )
    .unwrap()
}

fn sample(row: &Tracked, policy: &Arc<Preferences>, wall: u64, elapsed: u64) -> Authority {
    Authority {
        clock: Clock {
            unix_seconds: START + wall,
            elapsed: Duration::from_secs(elapsed),
        },
        allows_metadata: true,
        tracked: Some(row.clone()),
        policy: Some(Arc::clone(policy)),
    }
}

fn response(
    status: u16,
    fields: &[(&'static str, &'static str)],
    value: Value,
) -> Response<Cursor<Vec<u8>>> {
    let mut headers = HeaderMap::new();
    for &(k, v) in fields {
        headers.append(k, HeaderValue::from_static(v));
    }
    Response {
        status,
        headers,
        body: Cursor::new(serde_json::to_vec(&value).unwrap()),
    }
}

fn release() -> Value {
    json!({"tag_name": "2", "name": "Fixture", "published_at": "2026-09-01T00:00:00Z", "draft": false, "prerelease": false, "assets": []})
}

fn license(app: &Tracked) -> Value {
    json!({"path":"LICENSE", "html_url": format!("https://github.com/{}/blob/refs/tags/2/LICENSE", app.repo.key()), "license":{"spdx_id":"MIT"}})
}

fn no_send(
    _: &obtainium_windows::github_metadata::Request,
) -> Result<Response<Cursor<Vec<u8>>>, Failure> {
    panic!("blocked GitHub input must not reach the transport")
}

#[test]
fn rate_limit_at_license_stops_other_sources_and_requires_both_clocks() {
    let a = app("first");
    let b = app("second");
    let mut prefs = Preferences::default();
    prefs.set_default(7).unwrap();
    let prefs = Arc::new(prefs);
    let mut window = Window::default();
    let mut batch = window.begin_batch();
    let sent = std::cell::Cell::new(0);
    let hold = batch.check(
        &a,
        &prefs,
        |row| {
            // Advance the response clock only after issuing the second request.
            let offset = if sent.get() == 2 { 5 } else { 0 };
            sample(row, &prefs, offset, offset)
        },
        |request| {
            sent.set(sent.get() + 1);
            if request.url().path().ends_with("/license") {
                Ok(response(429, &[("retry-after", "60")], Value::Null))
            } else {
                Ok(response(200, &[], release()))
            }
        },
    );
    assert_eq!(sent.get(), 2);
    assert!(matches!(
        hold,
        Err(CheckError::Held(Hold::Cooldown { remaining: 60 }))
    ));
    // Passage of time within this same batch cannot restart the check.
    assert!(matches!(
        batch.check(&b, &prefs, |row| sample(row, &prefs, 70, 70), no_send),
        Err(CheckError::Held(Hold::Cooldown { remaining: 60 }))
    ));
    let hold = window
        .begin_batch()
        .check(&b, &prefs, |row| sample(row, &prefs, 95, 64), no_send);
    assert!(matches!(
        hold,
        Err(CheckError::Held(Hold::Cooldown { remaining: 1 }))
    ));
    let ready = window.begin_batch().check(
        &b,
        &prefs,
        |row| sample(row, &prefs, 96, 65),
        |request| {
            let result = if request.url().path().ends_with("/license") {
                license(&b)
            } else {
                release()
            };
            Ok(response(200, &[], result))
        },
    );
    assert!(matches!(ready, Ok(AgeChecked::Checked { .. })));
}

#[test]
fn final_success_can_latch_quota_and_uncertain_headers_stay_held() {
    let row = app("first");
    let other = app("second");
    let prefs = Arc::new(Preferences::default());
    let mut window = Window::default();
    let mut batch = window.begin_batch();
    let result = batch.check(
        &row,
        &prefs,
        |row| sample(row, &prefs, 0, 0),
        |request| {
            if request.url().path().ends_with("/license") {
                // A known exhausted quota with no trustworthy reset is not
                // permission to proceed, even though this response is valid.
                Ok(response(
                    200,
                    &[("x-ratelimit-remaining", "0")],
                    license(&row),
                ))
            } else {
                Ok(response(200, &[], release()))
            }
        },
    );
    assert!(matches!(result, Ok(AgeChecked::Checked { .. })));
    assert!(matches!(
        batch.check(&other, &prefs, |row| sample(row, &prefs, 1, 1), no_send),
        Err(CheckError::Held(Hold::NeedsReview))
    ));
    assert!(matches!(
        window.begin_batch().check(
            &other,
            &prefs,
            |row| sample(row, &prefs, 86_400, 86_400),
            no_send
        ),
        Err(CheckError::Held(Hold::NeedsReview))
    ));
}

#[test]
fn source_policy_consent_and_clock_changes_are_terminal_for_attempts() {
    let row = app("fixture");
    let policy = Arc::new(Preferences::default());
    for alteration in 0..5 {
        let mut window = Window::default();
        let mut batch = window.begin_batch();
        let count = std::cell::Cell::new(0);
        let result = batch.check(
            &row,
            &policy,
            |row| {
                let mut state = sample(row, &policy, 10, 10);
                if count.get() == 1 {
                    match alteration {
                        0 => state.allows_metadata = false,
                        1 => state.tracked.as_mut().unwrap().recorded_tag = Some("other".into()),
                        2 => state.policy = Some(Arc::new((*policy).clone())),
                        3 => state.clock.elapsed = Duration::from_secs(9),
                        _ => state.tracked = None,
                    }
                }
                state
            },
            |request| {
                assert!(request.url().path().ends_with("/releases/latest"));
                count.set(count.get() + 1);
                Ok(response(200, &[], release()))
            },
        );
        let expected = if alteration == 3 {
            Hold::ClockChanged
        } else {
            Hold::AuthorityChanged
        };
        assert!(matches!(result, Err(CheckError::Held(why)) if why == expected));
        assert_eq!(count.get(), 1);
        assert!(
            matches!(batch.check(&row, &policy, |row| sample(row, &policy, 11, 11), no_send), Err(CheckError::Held(why)) if why == expected)
        );
        if alteration == 3 {
            assert!(matches!(
                window.begin_batch().check(
                    &row,
                    &policy,
                    |row| sample(row, &policy, 11, 11),
                    no_send
                ),
                Err(CheckError::Held(Hold::ClockChanged))
            ));
        }
    }
}

#[test]
fn held_periodic_source_stays_at_cursor_without_later_publisher_calls() {
    let rows = [app("a"), app("b"), app("c")];
    let policy = Arc::new(Preferences::default());
    let mut window = Window::default();
    let mut batch = window.begin_batch();
    let root = std::env::temp_dir().join(format!("obtainium-github-window-{}", common::run_id()));
    std::fs::create_dir(&root).unwrap();
    let context = || Context {
        prefs: periodic::Preferences {
            interval_minutes: Some(60),
            unmetered_only: true,
            plugged_in_only: false,
            notify: false,
        },
        conditions: Conditions {
            network: Network::Unmetered,
            plugged_in: None,
            check_in_progress: false,
        },
        unix_seconds: START,
        monotonic: Duration::ZERO,
    };
    let mut calls = Vec::new();
    let result = run(&root, &rows, context, |row| {
        periodic_probe(batch.check(
            row,
            &policy,
            |row| sample(row, &policy, 0, 0),
            |request| {
                calls.push(row.repo.key());
                if row.repo.key() == "qa/b" {
                    return Ok(response(429, &[("retry-after", "1800")], Value::Null));
                }
                assert_eq!(row.repo.key(), "qa/a");
                let result = if request.url().path().ends_with("/license") {
                    license(row)
                } else {
                    release()
                };
                Ok(response(200, &[], result))
            },
        ))
    })
    .unwrap();
    assert_eq!(calls, ["qa/a", "qa/a", "qa/b"]);
    assert!(
        matches!(result, Status::Finished { outcome: BatchOutcome::TemporarilyFailed { retry_after_seconds: Some(1800), .. }, snapshot } if snapshot.omitted_for_time == 1)
    );
    assert_eq!(Journal::read(&root).unwrap().unwrap().after(), Some("qa/a"));
    assert!(!root.join("background.json").exists());
    std::fs::remove_dir_all(root).unwrap();
}

struct LocalProfile(std::path::PathBuf);
impl LocalProfile {
    fn create(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "obtainium-retained-window-{}-{tag}",
            common::run_id()
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn file(&self) -> std::path::PathBuf {
        self.0.join("github-cooldown.json")
    }
}
impl Drop for LocalProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn timed_journal_requires_new_elapsed_interval_after_restart() {
    use obtainium_windows::github_window::durable::DurableWindow;
    let root = LocalProfile::create("timed");
    let row = app("fixture");
    let policy = Arc::new(Preferences::default());
    let at = |wall, elapsed| sample(&row, &policy, wall, elapsed).clock;
    let mut active = DurableWindow::read(&root.0, at(0, 0)).unwrap();
    assert_eq!(active.run(false, |_| panic!("disabled")), Ok(None::<()>));
    active.run(true, |_| {}).unwrap();
    assert!(!root.file().exists());
    let outcome = active
        .run(true, |batch| {
            batch.check(
                &row,
                &policy,
                |row| sample(row, &policy, 0, 0),
                |_| {
                    let disk = std::fs::read_to_string(root.file()).unwrap();
                    assert!(disk.contains("in_flight"));
                    Ok(response(429, &[("retry-after", "60")], Value::Null))
                },
            )
        })
        .unwrap()
        .unwrap();
    assert!(matches!(
        outcome,
        Err(CheckError::Held(Hold::Cooldown { remaining: 60 }))
    ));
    let settled = std::fs::read(root.file()).unwrap();
    assert!(String::from_utf8_lossy(&settled).contains("wall_not_before"));
    // A large UTC advance across process startup does not bypass an elapsed
    // delay, because the old monotonic origin cannot be reused.
    let mut restart = DurableWindow::read(&root.0, at(3600, 0)).unwrap();
    let outcome = restart
        .run(true, |batch| {
            batch.check(&row, &policy, |row| sample(row, &policy, 3659, 59), no_send)
        })
        .unwrap()
        .unwrap();
    assert!(matches!(
        outcome,
        Err(CheckError::Held(Hold::Cooldown { remaining: 1 }))
    ));
    assert_eq!(std::fs::read(root.file()).unwrap(), settled);
    let complete = restart
        .run(true, |batch| {
            batch.check(
                &row,
                &policy,
                |row| sample(row, &policy, 3660, 60),
                |request| {
                    let result = if request.url().path().ends_with("/license") {
                        license(&row)
                    } else {
                        release()
                    };
                    Ok(response(200, &[], result))
                },
            )
        })
        .unwrap()
        .unwrap();
    assert!(matches!(complete, Ok(AgeChecked::Checked { .. })));
    assert!(
        std::fs::read_to_string(root.file())
            .unwrap()
            .contains("clear")
    );
    let mut rewound = DurableWindow::read(&root.0, at(3659, 0)).unwrap();
    for wall in [3659, 3660, 4000] {
        let outcome = rewound
            .run(true, |batch| {
                batch.check(
                    &row,
                    &policy,
                    |row| sample(row, &policy, wall, 2000),
                    no_send,
                )
            })
            .unwrap()
            .unwrap();
        assert!(matches!(outcome, Err(CheckError::Held(Hold::ClockChanged))));
    }
}

#[test]
fn uncompleted_batch_file_is_present_before_transport_and_blocks_restart() {
    use obtainium_windows::github_window::durable::{DurableWindow, Error};
    let root = LocalProfile::create("interrupted");
    let row = app("fixture");
    let prefs = Arc::new(Preferences::default());
    let at = |wall, elapsed| sample(&row, &prefs, wall, elapsed).clock;
    let mut active = DurableWindow::read(&root.0, at(0, 0)).unwrap();
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        active.run(true, |batch| {
            batch.check(
                &row,
                &prefs,
                |row| sample(row, &prefs, 0, 0),
                |_| -> Result<Response<Cursor<Vec<u8>>>, Failure> {
                    assert!(
                        std::fs::read_to_string(root.file())
                            .unwrap()
                            .contains("in_flight")
                    );
                    panic!("authored interruption between request and settlement");
                },
            )
        })
    }));
    assert!(interrupted.is_err());
    assert_eq!(
        active.run(true, |_| panic!("interrupted")),
        Err::<Option<()>, _>(Error::Interrupted)
    );
    let mut restart = DurableWindow::read(&root.0, at(3600, 0)).unwrap();
    let result = restart
        .run(true, |batch| {
            batch.check(
                &row,
                &prefs,
                |row| sample(row, &prefs, 86400, 2000),
                no_send,
            )
        })
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(CheckError::Held(Hold::NeedsReview))));
    assert!(
        std::fs::read_to_string(root.file())
            .unwrap()
            .contains("in_flight")
    );
}

#[test]
fn invalid_or_changed_journal_stays_unmodified_and_a_failed_start_cannot_send() {
    use obtainium_windows::github_window::durable::{DurableWindow, Error};
    let root = LocalProfile::create("invalid");
    let row = app("fixture");
    let prefs = Arc::new(Preferences::default());
    let at = sample(&row, &prefs, 0, 0).clock;
    for bytes in [b"unknown".to_vec(), vec![b' '; 1025], br#"{"schema":2,"observed_at":10,"state":{"kind":"clear"}}"#.to_vec(), br#"{"schema":1,"observed_at":10,"state":{"kind":"until","wall_not_before":9,"minimum_elapsed":3}}"#.to_vec()] {
        std::fs::write(root.file(), &bytes).unwrap();
        assert!(matches!(DurableWindow::read(&root.0, at), Err(Error::Invalid)));
        assert_eq!(std::fs::read(root.file()).unwrap(), bytes);
    }
    std::fs::remove_file(root.file()).unwrap();
    let mut absent = DurableWindow::read(&root.0.join("absent"), at).unwrap();
    let start = absent.run(true, |batch| {
        batch.check(&row, &prefs, |row| sample(row, &prefs, 0, 0), no_send)
    });
    assert!(matches!(start, Err(Error::Write)));
    assert!(!root.0.join("absent").exists());

    let mut active = DurableWindow::read(&root.0, at).unwrap();
    let mut requests = 0;
    let result = active.run(true, |batch| {
        batch.check(
            &row,
            &prefs,
            |row| sample(row, &prefs, 0, 0),
            |request| {
                requests += 1;
                assert!(request.url().path().ends_with("/releases/latest"));
                // A concurrent replacement after the durable start is not repaired.
                std::fs::write(root.file(), b"authored changed state").unwrap();
                Ok(response(200, &[], release()))
            },
        )
    });
    assert_eq!(requests, 1);
    assert!(matches!(result, Err(Error::Changed)));
    assert_eq!(
        std::fs::read(root.file()).unwrap(),
        b"authored changed state"
    );
}
