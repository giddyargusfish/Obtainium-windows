use super::*;

#[test]
fn source_link_stages_then_requires_add_and_does_not_trigger_startup_check() {
    let root = std::env::temp_dir().join(format!("obtainium-source-link-{}", crate::run_id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("apps.json");
    let existing: Tracked = serde_json::from_value(
        serde_json::json!({"repo":Repo::parse("qa/old").unwrap(),"recorded_tag":"v1"}),
    )
    .unwrap();
    save(&path, std::slice::from_ref(&existing)).unwrap();
    let before = std::fs::read(&path).unwrap();
    let window = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("Obtainium source link QA fixture").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            80,
            80,
            1020,
            690,
            null_mut(),
            null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    let mut ui = Ui::open_profile(window, Some(path.clone()));
    ui.fixture_no_io = true;
    ui.check_preferences = Some(check_preferences::Preferences {
        check_on_open: true,
    });
    ui.layout();
    ui.after_start(Some(source_link::startup(Some("obtainium://refresh"))));
    assert!(ui.pending.is_none());
    assert!(ui.banner.contains("Only single-source Add links"));
    ui.after_start(Some(source_link::startup(Some(
        "obtainium://add/?url=https://github.com/QA/Old",
    ))));
    assert_eq!(
        control_text(ui.h(INPUT)),
        "https://github.com/qa/old/releases"
    );
    assert!(ui.banner.contains("already tracked"));
    assert!(ui.pending.is_none());
    // The startup installed-app scan finishing must not replace the review.
    let finish_scan = |ui: &mut Ui| {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Vec::new()).unwrap();
        ui.inventory = Some(rx);
        ui.poll();
        assert!(ui.inventory.is_none());
    };
    let reviewed = ui.banner.clone();
    finish_scan(&mut ui);
    assert_eq!(ui.banner, reviewed);
    ui.banner = READY.into();
    finish_scan(&mut ui);
    assert_eq!(ui.banner, "Installed apps read from Windows.");
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let link = "obtainium://add/?url=https%3A%2F%2Fcodeberg.org%2FQA%2FNew";
    set_text(ui.h(INPUT), link);
    ui.command(ADD, BN_CLICKED as u16);
    let canonical = "https://codeberg.org/qa/new/releases";
    assert_eq!(control_text(ui.h(INPUT)), canonical);
    assert!(ui.banner.contains("Nothing was added or checked"));
    assert_eq!(ui.tracked, std::slice::from_ref(&existing));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(ui.pending.is_none() && ui.install.is_none());
    if std::env::var_os("OBTAINIUM_QA_SHOW_SOURCE_LINK").is_some() {
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        std::thread::sleep(std::time::Duration::from_secs(4));
    }
    // The existing Add action requires a second, separate invocation and
    // now sees a plain canonical source. Use a no-I/O check callback.
    let mut confirmed = false;
    ui.add_then(|_, app| {
        assert_eq!(app.repo, Repo::parse(canonical).unwrap());
        confirmed = true;
    });
    assert!(confirmed);
    let apps = load(&path).unwrap();
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0], existing);
    assert_eq!(apps[1].repo, Repo::parse(canonical).unwrap());
    assert_eq!(apps[1].installed, None);
    assert!(ui.pending.is_none() && ui.install.is_none());
    unsafe {
        DestroyWindow(window);
    }
    drop(ui);
    std::fs::remove_dir_all(root).unwrap();
}
