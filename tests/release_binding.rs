use obtainium_windows::{
    Asset, Repo, Tracked,
    release_binding::{Reply, SourceScope},
};
use serde_json::json;

fn tracked(url: &str) -> Tracked {
    serde_json::from_value(json!({"repo": Repo::parse(url).unwrap(), "recorded_tag":"v1"})).unwrap()
}

fn package() -> Asset {
    Asset {
        name: "fixture-x64.exe".into(),
        url: "https://github.com/example/tool/releases/download/v2/fixture-x64.exe"
            .parse()
            .unwrap(),
        size: 4,
        sha256: None,
    }
}

#[test]
fn a_worker_reply_matches_only_the_exact_source_and_unchanged_candidate_rules() {
    let app = tracked("example/tool");
    let scope = SourceScope::new(&app);
    assert_eq!(scope.key(), "example/tool");
    let reply = Reply::new(scope, Ok("fixture"));
    assert_eq!(reply.for_source(&app), Some(&Ok("fixture")));
    let mut changed = app.clone();
    changed.labels.name = "A new display label".into();
    assert_eq!(reply.for_source(&changed), Some(&Ok("fixture")));
    changed.options.package_filter = r"\.msi$".into();
    assert_eq!(reply.for_source(&changed), None);
    assert_eq!(
        reply.for_source(&tracked("https://codeberg.org/example/tool")),
        None
    );
}

#[test]
fn a_review_cannot_move_to_another_reply_asset_or_changed_source_record() {
    let app = tracked("example/tool");
    let pkg = package();
    let reply = Reply::new(SourceScope::new(&app), Ok("fixture"));
    let review = reply.start_review(&app, 3, pkg.clone()).unwrap();
    assert_eq!(review.position(), 3);
    assert_eq!(review.key(), "example/tool");
    assert!(review.matches(&app, &reply, &pkg));
    let replaced_reply = Reply::new(SourceScope::new(&app), Ok("fixture"));
    assert!(!review.matches(&app, &replaced_reply, &pkg));
    let mut changed = pkg.clone();
    changed.size += 1;
    assert!(!review.matches(&app, &reply, &changed));
    let mut changed = app.clone();
    changed.track_only = true;
    assert!(!review.matches(&changed, &reply, &pkg));
    assert!(reply.start_review(&changed, 3, pkg.clone()).is_none());
    changed.track_only = false;
    changed.recorded_tag = Some("v2".into());
    assert!(!review.matches(&changed, &reply, &pkg));
    changed.options.track_tags = true;
    assert!(
        Reply::new(SourceScope::new(&changed), Ok("fixture"))
            .start_review(&changed, 3, pkg.clone())
            .is_none()
    );
    assert!(
        Reply::<()>::new(SourceScope::new(&app), Err("fixture error".into()))
            .start_review(&app, 3, pkg)
            .is_none()
    );
}
