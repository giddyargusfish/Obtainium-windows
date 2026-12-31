mod common;
use obtainium_windows::file_history::{History, Print, record};

fn print(size: u64, digest: Option<u8>) -> Print {
    Print {
        size,
        sha256: digest.map(|byte| [byte; 32]),
    }
}

fn folder() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("obtainium-history-{}", common::run_id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_replaced_file_stays_flagged_until_accepted() {
    let root = folder();
    let mut history = History::read(&root).unwrap();
    history.observe("a/b", "v1", "app.exe", print(10, Some(1)));
    history.observe("a/b", "v2", "app.exe", print(20, Some(2)));
    assert!(history.changed("a/b").is_empty());
    history.observe("a/b", "v1", "app.exe", print(10, Some(3)));
    history.write(&root).unwrap();
    let mut history = History::read(&root).unwrap();
    let changed = history.changed("a/b");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].first, print(10, Some(1)));
    assert_eq!(changed[0].changed, Some(print(10, Some(3))));
    // Putting the original back does not clear the record of the change.
    history.observe("a/b", "v1", "app.exe", print(10, Some(1)));
    assert_eq!(history.changed("a/b").len(), 1);
    history.accept("a/b", "v1", "app.exe");
    assert!(history.changed("a/b").is_empty());
    history.observe("a/b", "v1", "app.exe", print(10, Some(3)));
    assert!(history.changed("a/b").is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn missing_facts_are_filled_in_and_a_size_change_counts() {
    let root = folder();
    let mut history = History::read(&root).unwrap();
    history.observe("a/b", "v1", "app.exe", print(10, None));
    history.observe("a/b", "v1", "app.exe", print(10, Some(1)));
    history.observe("a/b", "v1", "app.exe", print(0, Some(1)));
    assert!(history.changed("a/b").is_empty());
    history.observe("a/b", "v1", "app.exe", print(11, None));
    assert_eq!(history.changed("a/b").len(), 1);
    assert!(history.changed("c/d").is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_damaged_history_is_not_started_over() {
    let root = folder();
    std::fs::write(root.join("release-files.json"), b"{").unwrap();
    assert!(History::read(&root).is_err());
    // Nothing waiting means nothing to read or rewrite.
    record(&root).unwrap();
    assert_eq!(
        std::fs::read(root.join("release-files.json")).unwrap(),
        b"{"
    );
    std::fs::remove_dir_all(root).unwrap();
}
