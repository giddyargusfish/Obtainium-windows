use obtainium_windows::{
    InstalledApp, InstalledIdentity, Repo, Tracked,
    versioning::{Relation, compare, linked_entry},
};
use serde_json::json;

fn app(id: &str, name: &str, publisher: &str, version: &str) -> InstalledApp {
    InstalledApp {
        identity: InstalledIdentity {
            id: id.into(),
            name: name.into(),
            publisher: publisher.into(),
        },
        version: version.into(),
    }
}

fn linked(url: &str, entry: &InstalledApp) -> Tracked {
    serde_json::from_value(json!({"repo":Repo::parse(url).unwrap(), "installed":entry.identity, "recorded_tag":"unrelated"})).unwrap()
}

#[test]
fn vlc_only_compares_an_exact_linked_machine_nsis_registration() {
    let current = app(
        "machine64:VLC media player",
        "VLC media player",
        "VideoLAN",
        "3.0.9",
    );
    let mut source = linked(
        "https://www.videolan.org/vlc/download-windows.html",
        &current,
    );
    let entries = std::slice::from_ref(&current);
    assert_eq!(
        compare(&source, entries, "3.0.24"),
        Some(Relation::PublisherNewer)
    );
    assert_eq!(
        compare(&source, entries, "3.0.9"),
        Some(Relation::SameVlcVersion)
    );
    assert_eq!(
        compare(&source, entries, "3.0.8"),
        Some(Relation::RegisteredNewer)
    );
    assert_eq!(source.recorded_tag.as_deref(), Some("unrelated"));
    for tag in [
        "3.0.09",
        "3.0.9.0",
        "3.0.9-rc1",
        "v3.0.9",
        "3.0. 9",
        "3.0.999999",
        "4.0.0",
    ] {
        assert_eq!(compare(&source, entries, tag), None);
    }
    for imposter in [
        app(
            "machine64:VLC media player edition",
            "VLC media player",
            "VideoLAN",
            "3.0.9",
        ),
        app(
            "machine64:VLC media player",
            "VLC media player",
            "Not VideoLAN",
            "3.0.9",
        ),
        app(
            "user:VLC media player",
            "VLC media player",
            "VideoLAN",
            "3.0.9",
        ),
        app(
            "machine64:VLC media player",
            "VLC media player",
            "VideoLAN",
            "3.0.9.0",
        ),
    ] {
        let direct = linked(
            "https://www.videolan.org/vlc/download-windows.html",
            &imposter,
        );
        assert_eq!(
            compare(&direct, std::slice::from_ref(&imposter), "3.0.24"),
            None
        );
    }
    let other_view = app(
        "machine32:VLC media player",
        "VLC media player",
        "VideoLAN",
        "3.0.9",
    );
    assert_eq!(compare(&source, &[other_view], "3.0.24"), None);
    assert_eq!(
        compare(&source, &[current.clone(), current.clone()], "3.0.24"),
        None
    );
    source.track_only = true;
    assert_eq!(compare(&source, entries, "3.0.24"), None);
    source.track_only = false;
    source.options.track_tags = true;
    assert_eq!(compare(&source, entries, "3.0.24"), None);
    let mirror = linked("https://github.com/videolan/vlc", &current);
    assert_eq!(compare(&mirror, entries, "3.0.24"), None);
}

#[test]
fn gimp_inno_name_can_change_only_as_correlated_version_on_the_same_registry_key() {
    let older = app("user:GIMP-3_is1", "GIMP 3.2.6", "The GIMP Team", "3.2.6.0");
    let source = linked("https://www.gimp.org/downloads/", &older);
    assert_eq!(
        compare(&source, std::slice::from_ref(&older), "3.2.8"),
        Some(Relation::PublisherNewer)
    );
    let revised = app(
        "user:GIMP-3_is1",
        "GIMP 3.2.8-2",
        "The GIMP Team",
        "3.2.8.2",
    );
    assert_eq!(
        linked_entry(&source, std::slice::from_ref(&revised)),
        Some(&revised)
    );
    assert_eq!(
        compare(&source, std::slice::from_ref(&revised), "3.2.8"),
        Some(Relation::SameGimpBaseVersion)
    );
    assert_eq!(source.installed.as_ref().unwrap().name, "GIMP 3.2.6");
    let gate = |record| compare(&source, &[record], "3.2.8");
    for invalid in [
        app(
            "user:GIMP-3_is1",
            "GIMP 3.2.8-2",
            "The GIMP Team",
            "3.2.8.0",
        ),
        app(
            "user:GIMP-3_is1",
            "GIMP 3.2.8 RC",
            "The GIMP Team",
            "3.2.8.0",
        ),
        app(
            "user:GIMP-3_is1",
            "GIMP 3.2.8",
            "Unrelated publisher",
            "3.2.8.0",
        ),
        app(
            "machine64:GIMP-3_is1",
            "GIMP 3.2.8",
            "The GIMP Team",
            "3.2.8.0",
        ),
        app(
            "user:GIMP-3_other_is1",
            "GIMP 3.2.8",
            "The GIMP Team",
            "3.2.8.0",
        ),
        app("user:GIMP-3_is1", "GIMP 3.4.0", "The GIMP Team", "3.4.0.0"),
    ] {
        assert_eq!(gate(invalid), None);
    }
    assert_eq!(compare(&source, &[older, revised.clone()], "3.2.8"), None);
    assert_eq!(compare(&source, &[revised], "3.2.8-1"), None);
}
