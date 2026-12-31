use obtainium_windows::{
    Repo, decode_github_list_with_age,
    release_age::{AgeStatus, MinimumAge, Selection},
    release_options::ReleaseOptions,
};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

fn time(raw: &str) -> SystemTime {
    chrono::DateTime::parse_from_rfc3339(raw)
        .unwrap()
        .with_timezone(&chrono::Utc)
        .into()
}

fn event(tag: &str, published_at: Option<&str>, exe: bool) -> Value {
    json!({"tag_name": tag, "name": tag, "published_at": published_at, "draft": false, "prerelease": false,
        "assets": if exe { vec![json!({"name": "fixture-x64.exe", "browser_download_url": format!("https://github.com/example/tool/releases/download/{tag}/fixture-x64.exe"), "size": 5, "state": "uploaded"})] } else { vec![] }})
}

#[test]
fn whole_day_elapsed_not_calendar_day_with_fraction_and_offset() {
    let day = MinimumAge::resolve(1, None).unwrap();
    let pub_at = Some("2026-04-30T15:17:23.250+02:00");
    let just_before = time("2026-05-01T13:17:23.249999999Z");
    let boundary = time("2026-05-01T13:17:23.250Z");
    assert!(matches!(
        day.at(pub_at, just_before),
        AgeStatus::Deferred { .. }
    ));
    assert_eq!(day.at(pub_at, boundary), AgeStatus::MeetsMinimum);
    assert_eq!(
        day.at(Some("2026-04-30"), boundary),
        AgeStatus::PublicationTimeUnknown
    );
    assert_eq!(
        day.at(Some("2026-02-29T12:00:00Z"), boundary),
        AgeStatus::PublicationTimeUnknown
    );
    assert_eq!(day.at(None, boundary), AgeStatus::PublicationTimeUnknown);
    assert!(matches!(
        day.at(pub_at, UNIX_EPOCH),
        AgeStatus::Deferred { .. }
    ));
    assert_eq!(
        MinimumAge::resolve(7, Some(0))
            .unwrap()
            .at(pub_at, just_before),
        AgeStatus::Off
    );
    assert!(MinimumAge::resolve(8, None).is_err());
}

#[test]
fn age_exclusion_can_look_back_independently_of_package_fallback() {
    let repo = Repo::parse("example/tool").unwrap();
    let body = json!([
        event("v3", Some("2026-05-03T09:01:00Z"), true),
        event("v2", Some("2026-05-02T08:00:00Z"), false),
        event("v1", Some("2026-05-01T09:00:00Z"), true),
    ])
    .to_string();
    let age = MinimumAge::resolve(1, None).unwrap();
    let now = time("2026-05-04T09:00:00Z");
    for (fallback_to_older_release, expected) in [(false, "v2"), (true, "v1")] {
        let options = ReleaseOptions {
            fallback_to_older_release,
            ..Default::default()
        };
        assert!(
            matches!(decode_github_list_with_age(&repo, body.as_bytes(), &options, age, now).unwrap(), Selection::Available { release, age: AgeStatus::MeetsMinimum, age_displaced: true } if release.tag == expected)
        );
    }
    let options = ReleaseOptions {
        release_filter: "^v3$".into(),
        ..Default::default()
    };
    assert!(
        matches!(decode_github_list_with_age(&repo, body.as_bytes(), &options, age, now).unwrap(), Selection::Deferred { tag, review_after } if tag == "v3" && review_after.with_timezone(&chrono::Utc) == chrono::DateTime::<chrono::Utc>::from(time("2026-05-04T09:01:00Z")))
    );
}

#[test]
fn unknown_date_remains_unknown_and_tags_do_not_inherit_commit_age() {
    let repo = Repo::parse("example/tool").unwrap();
    let body = json!([
        event("v2", None, true),
        event("v1", Some("2026-05-01T00:00:00Z"), true)
    ])
    .to_string();
    let now = time("2026-05-04T09:00:00Z");
    let age = MinimumAge::resolve(7, None).unwrap();
    assert!(
        matches!(decode_github_list_with_age(&repo, body.as_bytes(), &Default::default(), age, now).unwrap(), Selection::Available { release, age: AgeStatus::PublicationTimeUnknown, age_displaced: false } if release.tag == "v2" && release.published.is_empty())
    );
    let options = ReleaseOptions {
        track_tags: true,
        ..Default::default()
    };
    assert!(decode_github_list_with_age(&repo, body.as_bytes(), &options, age, now).is_err());
}

fn tracked(repo: &str, baseline: &str) -> obtainium_windows::Tracked {
    serde_json::from_value(json!({ "repo": Repo::parse(repo).unwrap(), "recorded_tag": baseline }))
        .unwrap()
}

#[test]
fn checking_or_holding_a_new_result_clears_old_package_metadata_and_ignores_races() {
    use obtainium_windows::release_age::{CheckState, Context, Slot};
    let app = tracked("example/tool", "v2");
    let stamp = Context::new(&app, MinimumAge::resolve(1, None).unwrap());
    let initial = json!([event("v2", Some("2026-04-01T09:00:00Z"), true)]).to_string();
    let fresh = json!([event("v3", Some("2026-05-03T09:01:00Z"), true)]).to_string();
    let now = time("2026-05-04T09:00:00Z");
    let mut slot = Slot::default();
    let first = slot.begin(stamp.clone());
    assert!(slot.finish(first.decode(Ok(initial.as_bytes()), now)));
    assert!(
        matches!(slot.for_current(&stamp), Some(CheckState::NeedsNormalChecks { release, .. }) if release.tag == "v2" && release.assets.len() == 1)
    );
    let late = slot
        .begin(stamp.clone())
        .decode(Ok(initial.as_bytes()), now);
    assert_eq!(slot.for_current(&stamp), Some(&CheckState::Pending));
    let new = slot.begin(stamp.clone()).decode(Ok(fresh.as_bytes()), now);
    assert!(!slot.finish(late));
    assert!(slot.finish(new));
    assert!(
        matches!(slot.for_current(&stamp), Some(CheckState::Deferred { tag, .. }) if tag == "v3")
    );

    let mut other = Slot::default();
    let wrong_ticket = other
        .begin(stamp.clone())
        .decode(Ok(initial.as_bytes()), now);
    let next = slot.begin(stamp.clone());
    assert!(!slot.finish(wrong_ticket));
    assert!(slot.finish(next.decode(Err("fixture source unavailable".into()), now)));
    assert_eq!(slot.for_current(&stamp), Some(&CheckState::Unavailable));
    let next = slot.begin(stamp.clone());
    let mut changed = app.clone();
    changed.options.include_prereleases = true;
    let changed_stamp = Context::new(&changed, MinimumAge::resolve(1, None).unwrap());
    assert!(slot.for_current(&changed_stamp).is_none());
    assert!(
        slot.for_current(&Context::new(&app, MinimumAge::resolve(7, None).unwrap()))
            .is_none()
    );
    assert!(
        slot.for_current(&Context::new(
            &tracked("example/unrelated", "v2"),
            MinimumAge::resolve(1, None).unwrap()
        ))
        .is_none()
    );
    slot.invalidate();
    assert!(!slot.finish(next.decode(Ok(initial.as_bytes()), now)));
    assert!(slot.for_current(&stamp).is_none());
}

#[test]
fn aged_fallback_skipped_and_track_only_never_expose_packages_through_the_slot() {
    use obtainium_windows::release_age::{CheckState, Context, ReviewOnly, Slot};
    let age = MinimumAge::resolve(1, None).unwrap();
    let now = time("2026-05-04T09:00:00Z");
    let body = json!([
        event("v3", Some("2026-05-03T09:01:00Z"), true),
        event("v1", Some("2026-04-01T09:00:00Z"), true)
    ])
    .to_string();
    let mut slot = Slot::default();
    let mut app = tracked("example/tool", "v2");
    for reason in [
        ReviewOnly::AgeFallback,
        ReviewOnly::SkippedTag,
        ReviewOnly::TrackingOnly,
    ] {
        let stamp = Context::new(&app, age);
        let request = slot.begin(stamp.clone());
        assert!(slot.finish(request.decode(Ok(body.as_bytes()), now)));
        assert_eq!(
            slot.for_current(&stamp),
            Some(&CheckState::MetadataOnly {
                tag: "v1".into(),
                age: AgeStatus::MeetsMinimum,
                reason
            })
        );
        if app.skipped_tag.is_none() {
            app.skipped_tag = Some("v1".into());
        } else {
            app.track_only = true;
        }
    }
    assert_eq!(app.recorded_tag.as_deref(), Some("v2"));
}

#[test]
fn a_young_row_already_excluded_by_the_package_filter_does_not_relabel_the_ordinary_pick() {
    let repo = Repo::parse("example/tool").unwrap();
    let body = json!([
        event("v3", Some("2026-05-03T09:01:00Z"), false),
        event("v2", Some("2026-04-02T08:00:00Z"), true),
    ])
    .to_string();
    let options = ReleaseOptions {
        fallback_to_older_release: true,
        ..Default::default()
    };
    let age = MinimumAge::resolve(1, None).unwrap();
    let now = time("2026-05-04T09:00:00Z");
    assert!(
        matches!(decode_github_list_with_age(&repo, body.as_bytes(), &options, age, now).unwrap(), Selection::Available { release, age: AgeStatus::MeetsMinimum, age_displaced: false } if release.tag == "v2")
    );
}

#[test]
fn a_clock_reversal_invalidates_package_evidence_and_deferred_does_not_self_promote() {
    use obtainium_windows::release_age::{CheckState, Context, Slot};
    let app = tracked("example/tool", "v1");
    let context = Context::new(&app, MinimumAge::resolve(1, None).unwrap());
    let before = time("2026-05-04T09:00:00Z");
    let after = time("2026-05-04T09:02:00Z");
    let body = json!([event("v2", Some("2026-05-03T09:01:00Z"), true)]).to_string();
    let mut slot = Slot::default();
    let req = slot.begin(context.clone());
    assert!(slot.finish(req.decode(Ok(body.as_bytes()), before)));
    assert!(matches!(
        slot.for_current(&context),
        Some(CheckState::Deferred { .. })
    ));
    assert!(slot.package_metadata_at(&context, after).is_none());
    let req = slot.begin(context.clone());
    assert!(slot.finish(req.decode(Ok(body.as_bytes()), after)));
    assert_eq!(slot.package_metadata_at(&context, after).unwrap().tag, "v2");
    assert!(slot.package_metadata_at(&context, before).is_none());
    assert!(slot.package_metadata_at(&context, after).is_none());
}
