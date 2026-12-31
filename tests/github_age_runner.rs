use obtainium_windows::{
    Repo, Tracked,
    age_preferences::Preferences,
    release_age::{AgeStatus, ReviewOnly},
    source_policy::{AgeChecked, GitHubMetadata, github_checked_with_input},
};
use serde_json::{Value, json};
use std::time::SystemTime;

fn now() -> SystemTime {
    chrono::DateTime::parse_from_rfc3339("2026-09-25T18:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc)
        .into()
}
fn github() -> Tracked {
    serde_json::from_value(
        json!({ "repo": Repo::parse("qa/fixture").unwrap(), "recorded_tag": "baseline" }),
    )
    .unwrap()
}
fn release(tag: &str, published: Option<&str>) -> Value {
    json!({ "tag_name": tag, "name": tag, "published_at": published, "created_at": "2013-03-06T07:00:00Z", "draft": false, "prerelease": false,
        "assets": [{"name": "fixture-x64.exe", "size": 150, "state": "uploaded", "browser_download_url": format!("https://github.com/qa/fixture/releases/download/{tag}/fixture-x64.exe")}]
    })
}
fn evidence(tag: &str) -> Value {
    json!({ "path":"LICENSE", "html_url": format!("https://github.com/qa/fixture/blob/refs/tags/{tag}/LICENSE"), "license":{"spdx_id":"MIT"} })
}
fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

#[test]
fn accepts_designated_latest_without_reading_the_list_when_age_is_off_or_met() {
    let app = github();
    let mut prefs = Preferences::default();
    for (days, age) in [(0, AgeStatus::Off), (1, AgeStatus::MeetsMinimum)] {
        prefs.set_default(days).unwrap();
        let mut calls = vec![];
        let outcome = github_checked_with_input(&app, &prefs, now(), |request| {
            let response = match &request {
                GitHubMetadata::LatestRelease => {
                    bytes(&release("designated", Some("2026-09-24T18:00:00Z")))
                }
                GitHubMetadata::ExactTagLicense(tag) => {
                    assert_eq!(tag, "designated");
                    bytes(&evidence("designated"))
                }
                GitHubMetadata::FirstReleasePage => panic!("unnecessary list"),
            };
            calls.push(request);
            Ok(response)
        })
        .unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            matches!(outcome, AgeChecked::Checked {checked, age: status} if checked.tag == "designated" && checked.license.is_some() && status == age)
        );
    }
}

#[test]
fn younger_designated_release_only_allows_proven_older_metadata_without_license_request() {
    let app = github();
    let mut prefs = Preferences::default();
    prefs.set_default(1).unwrap();
    let latest = release("designated", Some("2026-09-25T09:00:00Z"));
    let unproved = release("unknown-date", None);
    let later = release("published-later", Some("2026-09-25T11:00:00Z"));
    let old = release("older", Some("2026-09-24T08:00:00Z"));
    for (feed, fallback) in [
        (json!([later, unproved, latest]), false),
        (json!([unproved, old]), true),
    ] {
        let outcome = github_checked_with_input(&app, &prefs, now(), |request| match request {
            GitHubMetadata::LatestRelease => Ok(bytes(&latest)),
            GitHubMetadata::FirstReleasePage => Ok(bytes(&feed)),
            GitHubMetadata::ExactTagLicense(_) => {
                panic!("a held or alternative release must not request a package license")
            }
        })
        .unwrap();
        if fallback {
            assert!(
                matches!(outcome, AgeChecked::MetadataOnly { tag, reason: ReviewOnly::AgeFallback } if tag == "older")
            );
        } else {
            assert!(matches!(outcome, AgeChecked::Deferred { tag, .. } if tag == "designated"));
        }
    }
}

#[test]
fn first_page_policy_and_license_validation_remain_independent_from_age() {
    let mut app = github();
    app.options.include_prereleases = true;
    let mut prefs = Preferences::default();
    prefs.set_default(7).unwrap();
    let outcome = github_checked_with_input(&app, &prefs, now(), |request| match request {
        GitHubMetadata::LatestRelease => panic!("ordinary option uses list order"),
        GitHubMetadata::FirstReleasePage => Ok(bytes(&json!([release("unknown-date", None)]))),
        GitHubMetadata::ExactTagLicense(tag) => {
            assert_eq!(tag, "unknown-date");
            Ok(bytes(&evidence("a-different-tag")))
        }
    })
    .unwrap();
    assert!(
        matches!(outcome, AgeChecked::LicenseUnverified { tag, age: AgeStatus::PublicationTimeUnknown, .. } if tag == "unknown-date")
    );
    app.options.track_tags = true;
    assert!(matches!(
        github_checked_with_input(&app, &prefs, now(), |_| panic!(
            "unsupported age should not request anything"
        ))
        .unwrap(),
        AgeChecked::AgeUnsupported
    ));
    prefs.set_override(&app.repo, Some(0)).unwrap();
    assert!(matches!(
        github_checked_with_input(&app, &prefs, now(), |_| panic!(
            "ordinary tag adapter is not the fixture runner"
        ))
        .unwrap(),
        AgeChecked::OrdinaryAdapterRequired
    ));
}

#[test]
fn disagreements_between_latest_and_first_page_hold_the_whole_check() {
    let app = github();
    let mut prefs = Preferences::default();
    prefs.set_default(1).unwrap();
    let latest = release("designated", Some("2026-09-25T09:00:00Z"));
    let changed = release("designated", Some("2026-09-24T09:00:00Z"));
    let outcome = github_checked_with_input(&app, &prefs, now(), |request| match request {
        GitHubMetadata::LatestRelease => Ok(bytes(&latest)),
        GitHubMetadata::FirstReleasePage => Ok(bytes(&json!([changed]))),
        GitHubMetadata::ExactTagLicense(_) => panic!("must stop before licence request"),
    });
    assert!(outcome.unwrap_err().contains("changed during the check"));
}
