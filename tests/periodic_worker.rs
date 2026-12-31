mod common;
use obtainium_windows::{
    Repo, Tracked,
    github_metadata::{Failure, Request, Response},
    periodic::{
        BatchOutcome, Conditions, Decision, Network, Preferences,
        runner::{Probe, Status},
        worker::{RESULT, Sample, read_consent, run_scheduled, write_consent},
    },
};
use std::{
    fs,
    io::Cursor,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use ureq::http::{HeaderMap, HeaderValue};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "obtainium-periodic-worker-{}-{}",
            common::run_id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn files(&self) -> usize {
        fs::read_dir(&self.0).unwrap().count()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn rows() -> Vec<Tracked> {
    ["one", "two"]
        .map(|name| format!("https://gitlab.com/example/{name}"))
        .map(|source| {
            serde_json::from_value(
                serde_json::json!({"repo": Repo::parse(&source).unwrap(), "recorded_tag": "1"}),
            )
            .unwrap()
        })
        .to_vec()
}

const ON: Preferences = Preferences {
    interval_minutes: Some(360),
    unmetered_only: false,
    plugged_in_only: false,
    notify: false,
};

fn online() -> Sample {
    Sample {
        conditions: Conditions {
            network: Network::Unmetered,
            plugged_in: Some(true),
            check_in_progress: false,
        },
        unix_seconds: 1_000_000,
        monotonic: Duration::ZERO,
    }
}

fn never(_: &Tracked) -> Probe {
    panic!("no publisher may be asked")
}

#[test]
fn without_saved_consent_nothing_is_asked_or_written() {
    let folder = Temp::new();
    obtainium_windows::save(&folder.0.join("apps.json"), &rows()).unwrap();
    let off = Status::Blocked(Decision::Disabled);
    assert_eq!(run_scheduled(&folder.0, online, never, no_send), Ok(off));
    assert_eq!(folder.files(), 1);
    for damaged in [
        "",
        "{}",
        r#"{"schema":2,"interval_minutes":360,"unmetered_only":false,"plugged_in_only":false,"notify":false}"#,
    ] {
        fs::write(folder.0.join("periodic-preferences.json"), damaged).unwrap();
        assert!(
            run_scheduled(&folder.0, online, never, no_send).is_err(),
            "{damaged}"
        );
        assert_eq!(folder.files(), 2);
    }
    write_consent(&folder.0, ON).unwrap();
    assert_eq!(read_consent(&folder.0), Ok(ON));
}

#[test]
fn a_due_batch_is_saved_apart_from_the_manual_report_and_not_repeated() {
    let folder = Temp::new();
    obtainium_windows::save(&folder.0.join("apps.json"), &rows()).unwrap();
    write_consent(&folder.0, ON).unwrap();
    let mut asked = 0;
    let status = run_scheduled(
        &folder.0,
        online,
        |_| {
            asked += 1;
            Probe::Tag("2".into())
        },
        no_send,
    );
    let Ok(Status::Finished { snapshot, .. }) = status else {
        panic!("{status:?}")
    };
    assert_eq!((asked, snapshot.results.len()), (2, 2));
    let saved = fs::read(folder.0.join(RESULT)).unwrap();
    assert_eq!(saved, serde_json::to_vec(&snapshot).unwrap());
    assert!(!folder.0.join("background.json").exists());
    assert!(matches!(
        run_scheduled(&folder.0, online, never, no_send),
        Ok(Status::Blocked(Decision::NotDueUntil(_)))
    ));
}

#[test]
fn turning_checks_off_or_changing_a_source_stops_the_next_request() {
    let folder = Temp::new();
    let list = folder.0.join("apps.json");
    obtainium_windows::save(&list, &rows()).unwrap();
    write_consent(&folder.0, ON).unwrap();
    let mut asked = 0;
    let status = run_scheduled(
        &folder.0,
        online,
        |_| {
            asked += 1;
            write_consent(&folder.0, Preferences::default()).unwrap();
            Probe::Tag("2".into())
        },
        no_send,
    );
    assert!(matches!(status, Ok(Status::Finished { .. })));
    assert_eq!(asked, 1);

    let folder = Temp::new();
    let list = folder.0.join("apps.json");
    obtainium_windows::save(&list, &rows()).unwrap();
    write_consent(&folder.0, ON).unwrap();
    let mut asked = 0;
    let status = run_scheduled(
        &folder.0,
        online,
        |_| {
            asked += 1;
            let mut changed = rows();
            changed[1].exclude_from_background = true;
            obtainium_windows::save(&list, &changed).unwrap();
            Probe::Tag("2".into())
        },
        no_send,
    );
    let Ok(Status::Finished { snapshot, .. }) = status else {
        panic!("{status:?}")
    };
    assert_eq!(asked, 1);
    assert!(
        snapshot.results[1]
            .error
            .as_deref()
            .unwrap()
            .contains("changed")
    );
}

fn no_send(_: &Request) -> Result<Response<Cursor<Vec<u8>>>, Failure> {
    panic!("GitHub must not be asked")
}

fn github() -> Vec<Tracked> {
    ["one", "two"]
        .map(|name| {
            serde_json::from_value(serde_json::json!({
                "repo": Repo::parse(&format!("example/{name}")).unwrap(), "recorded_tag": "1"
            }))
            .unwrap()
        })
        .to_vec()
}

fn answer(status: u16, fields: &[(&'static str, &'static str)], body: String) -> Reply {
    let mut headers = HeaderMap::new();
    for &(name, value) in fields {
        headers.append(name, HeaderValue::from_static(value));
    }
    Ok(Response {
        status,
        headers,
        body: Cursor::new(body.into_bytes()),
    })
}

type Reply = Result<Response<Cursor<Vec<u8>>>, Failure>;

/// The latest release of `example/one`, then its license.
fn published(request: &Request) -> Reply {
    let body = if request.url().path().ends_with("/license") {
        serde_json::json!({"path": "LICENSE",
            "html_url": "https://github.com/example/one/blob/refs/tags/2/LICENSE",
            "license": {"spdx_id": "MIT"}})
    } else {
        serde_json::json!({"tag_name": "2", "name": "Fixture", "draft": false,
            "prerelease": false, "published_at": "1970-01-12T00:00:00Z", "assets": []})
    };
    answer(200, &[], body.to_string())
}

#[test]
fn a_github_rate_limit_pauses_the_batch_and_outlives_the_process() {
    let folder = Temp::new();
    obtainium_windows::save(&folder.0.join("apps.json"), &github()).unwrap();
    write_consent(&folder.0, ON).unwrap();
    let mut sent = Vec::new();
    let status = run_scheduled(&folder.0, online, never, |request| {
        sent.push(request.url().path().to_owned());
        if request.url().path().starts_with("/repos/example/two") {
            answer(429, &[("retry-after", "86400")], String::new())
        } else {
            published(request)
        }
    });
    let Ok(Status::Finished { outcome, snapshot }) = status else {
        panic!("{status:?}")
    };
    assert_eq!(sent.len(), 3);
    assert_eq!(snapshot.results[0].tag.as_deref(), Some("2"));
    assert!(matches!(
        outcome,
        BatchOutcome::TemporarilyFailed {
            retry_after_seconds: Some(86400),
            ..
        }
    ));
    let cooldown = folder.0.join("github-cooldown.json");
    assert!(cooldown.exists());

    // Even if the schedule's own progress is lost, GitHub is left alone.
    fs::remove_file(folder.0.join("periodic-progress.json")).unwrap();
    let later = || Sample {
        unix_seconds: 1_000_060,
        ..online()
    };
    let status = run_scheduled(&folder.0, later, never, no_send);
    let Ok(Status::Finished { snapshot, .. }) = status else {
        panic!("{status:?}")
    };
    assert!(snapshot.results.iter().all(|result| result.tag.is_none()));

    fs::write(cooldown, "damaged").unwrap();
    assert!(run_scheduled(&folder.0, later, never, no_send).is_err());
}

#[test]
fn another_publisher_asking_to_wait_pauses_the_batch() {
    let folder = Temp::new();
    obtainium_windows::save(&folder.0.join("apps.json"), &rows()).unwrap();
    write_consent(&folder.0, ON).unwrap();
    let mut asked = 0;
    let status = run_scheduled(
        &folder.0,
        online,
        |_| {
            asked += 1;
            Probe::Temporary {
                retry_after_seconds: Some(90_000),
            }
        },
        no_send,
    );
    assert!(matches!(
        status,
        Ok(Status::Finished {
            outcome: BatchOutcome::TemporarilyFailed {
                retry_after_seconds: Some(90_000),
                ..
            },
            ..
        })
    ));
    assert_eq!(asked, 1);
    let soon = || Sample {
        unix_seconds: 1_080_000,
        ..online()
    };
    assert!(matches!(
        run_scheduled(&folder.0, soon, never, no_send),
        Ok(Status::Blocked(Decision::NotDueUntil(1_090_000)))
    ));
}

#[test]
fn a_minimum_release_age_defers_young_github_releases() {
    for (days, expected) in [(1, Some("2")), (7, None)] {
        let folder = Temp::new();
        obtainium_windows::save(&folder.0.join("apps.json"), &github()[..1]).unwrap();
        write_consent(&folder.0, ON).unwrap();
        let mut profile = obtainium_windows::age_preferences::Profile::read(&folder.0).unwrap();
        profile.preferences.set_default(days).unwrap();
        profile.save().unwrap();
        // Published two days before the sampled time.
        let now = || Sample {
            unix_seconds: 13 * 86_400,
            ..online()
        };
        let status = run_scheduled(&folder.0, now, never, |request| {
            if request.url().path().ends_with("/releases") {
                let latest = published(request)?.body.into_inner();
                let list = format!("[{}]", String::from_utf8(latest).unwrap());
                answer(200, &[], list)
            } else {
                published(request)
            }
        });
        let Ok(Status::Finished { snapshot, .. }) = status else {
            panic!("{status:?}")
        };
        assert_eq!(snapshot.results[0].tag.as_deref(), expected, "{days} days");
    }
}
