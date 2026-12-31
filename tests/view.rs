mod common;
use obtainium_windows::{
    InstalledIdentity, Tracked, translation,
    view::{Group, GroupKey, ReleaseFacts, Row, Settings, Sort, find_app_row, layout},
};
use serde_json::json;

fn tracked() -> Vec<Tracked> {
    let backup = json!({"apps":[
        {"url":"https://github.com/a/device","name":"Device", "author":"Robot Org", "categories":["Graphics","Tools"]},
        {"url":"https://codeberg.org/b/media","name":"Media", "author":"Audio Org", "categories":["tools"]},
        {"url":"https://gitlab.com/c/assist","name":"Assist", "pinned":true},
        {"url":"https://www.gimp.org/downloads/"}
    ]});
    translation::plan(backup.to_string().as_bytes(), &[])
        .unwrap()
        .add
}

fn ids(rows: &[Row]) -> Vec<usize> {
    rows.iter().filter_map(Row::app_index).collect()
}

#[test]
fn grouped_search_counts_apps_once_and_retains_exact_selection_in_either_category() {
    let apps = tracked();
    let prefs = Settings {
        group: Group::Category,
        ..Default::default()
    };
    let rows = layout(&apps, "tools", prefs, |_| Default::default());
    assert_eq!(rows.visible_apps, 2);
    assert_eq!(ids(&rows.rows), [0, 0, 1]);
    assert!(
        matches!(&rows.rows[0], Row::Header { name, count: 1, collapsed: false, .. } if name == "Graphics")
    );
    assert!(
        matches!(&rows.rows[2], Row::Header { name, count: 2, collapsed: false, .. } if name == "Tools")
    );
    let tools = GroupKey::Named("tools".into());
    assert_eq!(find_app_row(&rows.rows, 0, Some(&tools)), Some(3));
    assert_eq!(find_app_row(&rows.rows, 0, None), Some(1));
    assert_eq!(find_app_row(&rows.rows, 2, None), None);
    assert!(rows.rows[0].app_index().is_none());
    assert!(
        layout(&apps, "no match", prefs, |_| Default::default())
            .rows
            .is_empty()
    );
    let all = layout(&apps, "", prefs, |_| Default::default());
    assert!(
        matches!(&all.rows[5], Row::Header { name, count: 2, collapsed: false, .. } if name == "Uncategorized")
    );
    assert_eq!(all.visible_apps, 4);
}

#[test]
fn sorts_by_title_author_added_and_known_release_dates_without_reversing_pins() {
    let mut apps = tracked();
    let prefs = |sort, descending| Settings {
        sort,
        descending,
        ..Default::default()
    };
    let order = |sort, descending| {
        ids(&layout(&apps, "", prefs(sort, descending), |row| {
            let date = match row.repo.project().as_str() {
                "a/device" => "2026-12-23",
                "b/media" => "2025-10-15",
                _ => "",
            };
            ReleaseFacts {
                date: date.into(),
                tag_changed: false,
            }
        })
        .rows)
    };
    assert_eq!(order(Sort::Name, false), [2, 0, 3, 1]);
    assert_eq!(order(Sort::Author, false), [2, 1, 0, 3]);
    assert_eq!(order(Sort::Added, true), [2, 3, 1, 0]);
    assert_eq!(order(Sort::ReleaseDate, true), [2, 0, 1, 3]);
    assert_eq!(order(Sort::ReleaseDate, false), [2, 1, 0, 3]);
    apps[1].installed = Some(InstalledIdentity {
        id: "test".into(),
        name: "Fixture".into(),
        publisher: "Fixture".into(),
    });
    let flags = Settings {
        changed_first: true,
        unlinked_last: true,
        ..Default::default()
    };
    let ordered = layout(&apps, "", flags, |row| ReleaseFacts {
        tag_changed: row.repo.project() == "gimp/gimp",
        ..Default::default()
    });
    assert_eq!(ids(&ordered.rows), [2, 1, 3, 0]);
}

#[test]
fn settings_reopen_without_changing_app_list_and_bad_state_stays_visible() {
    let root = std::env::temp_dir().join(format!("obtainium-view-settings-{}", common::run_id()));
    let apps = tracked();
    let app_file = root.join("apps.json");
    obtainium_windows::save(&app_file, &apps).unwrap();
    let old = std::fs::read(&app_file).unwrap();
    assert_eq!(Settings::read(&root).unwrap(), Settings::default());
    let view = Settings {
        group: Group::Category,
        sort: Sort::Added,
        descending: true,
        collapse_groups_on_startup: true,
        ..Default::default()
    };
    view.write(&root).unwrap();
    assert_eq!(Settings::read(&root).unwrap(), view);
    assert_eq!(std::fs::read(&app_file).unwrap(), old);
    std::fs::write(root.join("list-view.json"), "not valid").unwrap();
    assert!(Settings::read(&root).is_err());
    assert_eq!(
        std::fs::read(root.join("list-view.json")).unwrap(),
        b"not valid"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn multi_marks_bind_to_one_source_across_headers_duplicates_and_reordering() {
    use obtainium_windows::view::Marks;
    let mut apps = tracked();
    let category = Settings {
        group: Group::Category,
        ..Default::default()
    };
    let original = layout(&apps, "tools", category, |_| Default::default());
    let mut marks = Marks::default();
    assert!(marks.is_empty());
    assert!(!marks.toggle_row(&original.rows, 0, &apps));
    assert!(!marks.toggle_row(&original.rows, 100, &apps));
    assert!(marks.toggle_row(&original.rows, 1, &apps));
    assert_eq!(marks.len(), 1);
    assert_eq!(marks.selected(&apps).next().unwrap().repo.key(), "a/device");
    assert!(marks.toggle_row(&original.rows, 3, &apps));
    assert!(marks.is_empty());
    assert!(marks.toggle_row(&original.rows, 1, &apps));
    assert!(marks.toggle_row(&original.rows, 4, &apps));
    apps.reverse();
    let reordered = layout(
        &apps,
        "",
        Settings {
            group: Group::Source,
            descending: true,
            ..Default::default()
        },
        |_| Default::default(),
    );
    marks.prune_hidden(&reordered.rows, &apps);
    assert_eq!(
        marks
            .selected(&apps)
            .map(|app| app.repo.project())
            .collect::<Vec<_>>(),
        ["b/media", "a/device"]
    );
    let media_only = layout(&apps, "Audio Org", category, |_| Default::default());
    marks.prune_hidden(&media_only.rows, &apps);
    assert_eq!(marks.len(), 1);
    assert!(
        marks
            .selected(&apps)
            .all(|app| app.repo.project() == "b/media")
    );
    marks.prune_hidden(&reordered.rows, &apps);
    assert_eq!(marks.len(), 1);
    let copy = marks.selected(&apps).next().unwrap().clone();
    apps.push(copy);
    assert_eq!(marks.selected(&apps).count(), 1);
}

#[test]
fn collapsing_is_display_only_across_duplicate_groups_search_and_marks() {
    use obtainium_windows::view::{Collapsed, Marks};
    let apps = tracked();
    let prefs = Settings {
        group: Group::Category,
        ..Default::default()
    };
    let full = || layout(&apps, "tools", prefs, |_| Default::default());
    let mut collapsed = Collapsed::default();
    let mut marks = Marks::default();
    let mut rows = full();
    assert!(marks.toggle_row(&rows.rows, 4, &apps));
    collapsed.toggle(prefs.group, GroupKey::Named("tools".into()));
    marks.prune_hidden(&rows.rows, &apps);
    collapsed.hide_closed_rows(prefs.group, &mut rows.rows);
    assert_eq!(rows.visible_apps, 2);
    assert_eq!(ids(&rows.rows), [0]);
    assert!(matches!(
        &rows.rows[2],
        Row::Header {
            count: 2,
            collapsed: true,
            ..
        }
    ));
    assert!(!marks.toggle_row(&rows.rows, 2, &apps));
    assert_eq!(
        marks.selected(&apps).next().unwrap().repo.key(),
        "codeberg.org/b/media"
    );
    let mut rows = full();
    collapsed.close_all(prefs.group, &rows.rows);
    collapsed.hide_closed_rows(prefs.group, &mut rows.rows);
    assert!(ids(&rows.rows).is_empty());
    let mut source = layout(
        &apps,
        "tools",
        Settings {
            group: Group::Source,
            ..prefs
        },
        |_| Default::default(),
    );
    collapsed.hide_closed_rows(Group::Source, &mut source.rows);
    assert_eq!(ids(&source.rows).len(), 2);
    collapsed.toggle(prefs.group, GroupKey::Named("tools".into()));
    let mut rows = full();
    collapsed.hide_closed_rows(prefs.group, &mut rows.rows);
    assert_eq!(ids(&rows.rows), [0, 1]);
    let unmatched = layout(&apps, "missing", prefs, |_| Default::default());
    marks.prune_hidden(&unmatched.rows, &apps);
    assert!(marks.is_empty());
}
