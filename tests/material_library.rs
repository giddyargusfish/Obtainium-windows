#![cfg(feature = "qa-fixtures")]

use obtainium_windows::{
    Repo, Tracked,
    material_view::library::{Error, Frame, Row},
    view::{Collapsed, Group, GroupKey, Settings, Sort},
};
use serde_json::json;

fn item(key: &str, categories: &[&str]) -> Tracked {
    serde_json::from_value(json!({"repo":Repo::parse(key).unwrap(),"labels":{"name":"Same App", "categories":categories}})).unwrap()
}

#[test]
fn a_stale_row_hit_cannot_select_the_new_occupant_or_survive_a_new_frame() {
    let first = item("fixture/first", &[]);
    let second = item("fixture/second", &[]);
    let prefs = Settings {
        sort: Sort::Added,
        ..Default::default()
    };
    let make = |apps: &[Tracked]| {
        Frame::build(apps, "", prefs, &Collapsed::default(), |_| {
            Default::default()
        })
        .unwrap()
    };
    let old = make(&[first.clone(), second.clone()]);
    let hit = old.hit(0).unwrap();
    let selected = old.select(&hit).unwrap().clone();
    let reordered = make(&[second.clone(), first.clone()]);
    assert!(reordered.select(&hit).is_none());
    assert_eq!(reordered.reconcile(&selected), Some(1));
    assert_eq!(
        reordered.select(&reordered.hit(0).unwrap()).unwrap().repo,
        second.repo
    );
    let same_position = make(&[first.clone(), second.clone()]);
    assert!(same_position.select(&hit).is_none());
    assert_eq!(make(&[second]).reconcile(&selected), None);
}

#[test]
fn duplicate_occurrences_preserve_category_until_it_is_hidden() {
    let first = item("fixture/first", &["Art", "Tools"]);
    let second = item("fixture/second", &["Tools"]);
    let prefs = Settings {
        group: Group::Category,
        ..Default::default()
    };
    let mut collapsed = Collapsed::default();
    let apps = [first, second];
    let make = |filter: &str, collapsed: &Collapsed| {
        Frame::build(&apps, filter, prefs, collapsed, |_| Default::default()).unwrap()
    };
    let frame = make("", &collapsed);
    assert_eq!(frame.matching_sources(), 2);
    assert!(matches!(frame.rows()[2], Row::Header { count: 2, .. }));
    assert!(frame.select(&frame.hit(2).unwrap()).is_none());
    let selected = frame.select(&frame.hit(3).unwrap()).unwrap();
    assert_eq!(selected.group, Some(GroupKey::Named("tools".into())));
    assert_eq!(frame.reconcile(selected), Some(3));
    collapsed.toggle(Group::Category, GroupKey::Named("tools".into()));
    let changed = make("", &collapsed);
    assert_eq!(changed.matching_sources(), 2);
    assert_eq!(changed.reconcile(selected), Some(1));
    assert!(changed.select(&frame.hit(3).unwrap()).is_none());
    assert_eq!(make("no match", &collapsed).reconcile(selected), None);
}

#[test]
fn duplicate_exact_sources_do_not_create_a_partially_selectable_frame() {
    let item = item("fixture/same", &["Art"]);
    let result = Frame::build(
        &[item.clone(), item],
        "no match",
        Settings::default(),
        &Collapsed::default(),
        |_| Default::default(),
    );
    assert!(matches!(result, Err(Error::AmbiguousSource)));
}
