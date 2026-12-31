use obtainium_windows::periodic::{
    Preferences,
    task::{ARGUMENT, Mismatch, Task},
};

const SID: &str = "S-1-5-21-1111111111-2222222222-3333333333-1001";
const APP: &str = r"C:\Tools & more\Obtainium\obtainium-windows.exe";
const START: &str = "2026-05-01T09:00:00";

fn preferences(minutes: u32, plugged_in_only: bool) -> Preferences {
    Preferences {
        interval_minutes: Some(minutes),
        plugged_in_only,
        ..Default::default()
    }
}

fn task() -> Task {
    Task::new(preferences(360, false), SID, APP).unwrap()
}

#[test]
fn only_an_opted_in_bounded_local_user_task_can_be_described() {
    assert!(Task::new(Preferences::default(), SID, APP).is_err());
    for minutes in [0, 14, 44_641] {
        assert!(Task::new(preferences(minutes, false), SID, APP).is_err());
    }
    assert!(Task::new(preferences(15, false), SID, APP).is_ok());
    for sid in ["S-1-5-18", "S-1-5-32-544", "S-1-5-21-1-2-3", "someone"] {
        assert!(
            Task::new(preferences(15, false), sid, APP).is_err(),
            "{sid}"
        );
    }
    for path in [
        r"\\server\share\app.exe",
        r"app.exe",
        r"C:\a\..\app.exe",
        r"C:\%TEMP%\app.exe",
        r"C:\a\$(Arg0).exe",
        r#"C:\a\"app.exe"#,
        r"C:\a\app.cmd",
        "C:/a/app.exe",
    ] {
        assert!(
            Task::new(preferences(15, false), SID, path).is_err(),
            "{path}"
        );
    }
    for start in [
        "",
        "2026-05-01",
        "2026-02-30T09:00:00",
        "2026-05-01T09:00:00Z",
    ] {
        assert!(task().definition(start).is_err(), "{start}");
    }
}

#[test]
fn a_definition_verifies_against_itself_and_rewritten_durations() {
    let xml = task().definition(START).unwrap();
    assert!(xml.contains("Tools &amp; more") && xml.contains(ARGUMENT));
    assert_eq!(task().verify(&xml), Ok(()));
    let rewritten = xml
        .replace("PT360M", "PT6H")
        .replace("PT10M", "PT600S")
        .replace("<RunLevel>LeastPrivilege</RunLevel>", "")
        .replace("<Hidden>false</Hidden>", "")
        .replace(
            "<Triggers>",
            "<RegistrationInfo><URI>\\x</URI></RegistrationInfo><Triggers>",
        );
    assert_eq!(task().verify(&rewritten), Ok(()));
    let battery = Task::new(preferences(360, true), SID, APP).unwrap();
    assert_eq!(battery.verify(&battery.definition(START).unwrap()), Ok(()));
    assert_eq!(battery.verify(&xml), Err(Mismatch::Changed("battery rule")));
}

#[test]
fn foreign_moved_and_altered_tasks_are_told_apart() {
    let xml = task().definition(START).unwrap();
    let after = |from: &str, to: &str| {
        assert!(xml.contains(from), "{from}");
        task().verify(&xml.replace(from, to)).unwrap_err()
    };
    assert_eq!(after(ARGUMENT, "--other"), Mismatch::NotOurs);
    assert_eq!(
        after(
            "</Exec>",
            "</Exec><Exec><Command>C:\\x.exe</Command></Exec>"
        ),
        Mismatch::NotOurs
    );
    assert_eq!(after("obtainium-windows.exe", "old.exe"), Mismatch::Moved);
    for (from, to, part) in [
        (SID, "S-1-5-18", "account"),
        ("InteractiveToken", "Password", "account"),
        ("LeastPrivilege", "HighestAvailable", "privileges"),
        ("PT360M", "PT1M", "schedule"),
        ("</TimeTrigger>", "</TimeTrigger><BootTrigger/>", "schedule"),
        (
            "</Repetition>",
            "<Duration>P1D</Duration></Repetition>",
            "schedule",
        ),
        (
            "<Enabled>true</Enabled>",
            "<Enabled>false</Enabled>",
            "turned off",
        ),
        ("IgnoreNew", "Parallel", "settings"),
        ("<Hidden>false", "<Hidden>true", "settings"),
        ("PT10M", "PT0S", "settings"),
    ] {
        assert_eq!(after(from, to), Mismatch::Changed(part), "{from} -> {to}");
    }
    for broken in ["", "<Task/>", "<!DOCTYPE a []><a/>"] {
        assert_eq!(task().verify(broken), Err(Mismatch::Unreadable));
    }
}
