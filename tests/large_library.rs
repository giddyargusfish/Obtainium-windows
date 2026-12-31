use obtainium_windows::{
    InstalledIdentity, Repo, Tracked,
    view::{Group, GroupKey, Marks, ReleaseFacts, Row, Settings, Sort, find_app_row, layout},
};
use std::{hint::black_box, path::PathBuf, time::Instant};

const SIZE: usize = 900;
const EXACT: &str = "qa/app-0420";

fn fixture() -> Vec<Tracked> {
    (0..SIZE).map(|i| {
        let repo = Repo::parse(&format!("qa/app-{i:04}")).unwrap();
        let installed = if i == 420 {
            let id = std::env::var("OBTAINIUM_QA_PORTABLE_PATH")
                .unwrap_or_else(|_| r"C:\Fixture\AcceptancePe\obtainium-fixture-x64-8.1.2.3-setup.exe".into());
            Some(InstalledIdentity {
                id: format!("portable:{id}"),
                name: id.rsplit('\\').next().unwrap().to_owned(),
                publisher: String::new(),
            })
        } else { None };
        serde_json::from_value(serde_json::json!({
            "repo": repo, "recorded_tag": "1", "installed": installed, "pinned": i.is_multiple_of(53),
            "labels": {"name": format!("Fixture App {i:04}"), "author": format!("Team {}", i % 6),
                "categories": ["Graphics", "Tools", format!("Bucket {}", i % 10)]}
        })).unwrap()
    }).collect()
}

fn grouped() -> Settings {
    Settings {
        group: Group::Category,
        sort: Sort::Name,
        changed_first: true,
        ..Default::default()
    }
}

fn facts(app: &Tracked) -> ReleaseFacts {
    if app.pinned {
        ReleaseFacts {
            date: "2026-10-29".into(),
            tag_changed: true,
        }
    } else {
        ReleaseFacts::default()
    }
}

#[test]
fn dense_library_filter_sort_and_duplicate_groups_keep_the_exact_installed_link() {
    let mut apps = fixture();
    let original_link = apps[420].installed.clone().unwrap();
    let original = layout(&apps, "", grouped(), facts);
    assert_eq!(original.visible_apps, SIZE);
    assert_eq!(original.rows.len(), SIZE * 3 + 12);
    let graphics = GroupKey::Named("graphics".into());
    let tools = GroupKey::Named("tools".into());
    let mut marks = Marks::default();
    let a = find_app_row(&original.rows, 420, Some(&graphics)).unwrap();
    let b = find_app_row(&original.rows, 420, Some(&tools)).unwrap();
    assert_ne!(a, b);
    assert!(marks.toggle_row(&original.rows, a, &apps));
    assert!(marks.toggle_row(&original.rows, b, &apps));
    assert_eq!(marks.len(), 0);
    assert!(marks.toggle_row(&original.rows, b, &apps));
    apps.reverse();
    let filtered = layout(
        &apps,
        EXACT,
        Settings {
            descending: true,
            sort: Sort::ReleaseDate,
            ..grouped()
        },
        facts,
    );
    assert_eq!(filtered.visible_apps, 1);
    assert_eq!(filtered.rows.len(), 6);
    marks.prune_hidden(&filtered.rows, &apps);
    let selected = marks.selected(&apps).collect::<Vec<_>>();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].repo.key(), EXACT);
    assert_eq!(selected[0].installed.as_ref(), Some(&original_link));
    let new = find_app_row(&filtered.rows, SIZE - 1 - 420, Some(&tools)).unwrap();
    assert!(
        matches!(filtered.rows[new], Row::App { index, .. } if apps[index].repo.key() == EXACT && apps[index].installed.as_ref() == Some(&original_link))
    );
    let hidden = layout(&apps, "unavailable fixture", grouped(), facts);
    marks.prune_hidden(&hidden.rows, &apps);
    assert!(marks.is_empty());
}

#[test]
#[ignore = "explicit offline benchmark; output is observation not an enforced threshold"]
fn record_layout_timings_for_a_dense_authored_library() {
    let apps = fixture();
    for (label, filter, settings) in [
        ("grouped-unfiltered", "", grouped()),
        (
            "filter-then-sort",
            "TEAM 0 tools",
            Settings {
                sort: Sort::Author,
                ..grouped()
            },
        ),
        (
            "exact-source",
            EXACT,
            Settings {
                sort: Sort::ReleaseDate,
                descending: true,
                ..grouped()
            },
        ),
    ] {
        let _ = black_box(layout(black_box(&apps), filter, settings, facts));
        let mut times = Vec::new();
        for _ in 0..31 {
            let start = Instant::now();
            let _ = black_box(layout(black_box(&apps), filter, settings, facts));
            times.push(start.elapsed());
        }
        times.sort_unstable();
        eprintln!(
            "{label}, {SIZE} tracked: median {:?}, p95 {:?}, 31 samples (layout only)",
            times[15], times[29]
        );
    }
}

#[test]
#[ignore = "writes synthetic data only to an explicitly named new local fixture directory"]
fn write_authored_qa_profile() {
    let profile = std::env::var_os("OBTAINIUM_QA_LIBRARY_DIR")
        .expect("choose a new folder with OBTAINIUM_QA_LIBRARY_DIR");
    let profile = PathBuf::from(profile);
    std::fs::create_dir(&profile).unwrap();
    let apps = fixture();
    obtainium_windows::save(&profile.join("apps.json"), &apps).unwrap();
    grouped().write(&profile).unwrap();
    assert_eq!(
        obtainium_windows::load(&profile.join("apps.json"))
            .unwrap()
            .len(),
        SIZE
    );
}
