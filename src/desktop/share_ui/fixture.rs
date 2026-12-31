use super::*;
use obtainium_windows::source_policy::checked_github_fixture;

fn app(source: &str) -> Tracked {
    serde_json::from_value(
        serde_json::json!({"repo":Repo::parse(source).unwrap(),"recorded_tag":"v1"}),
    )
    .unwrap()
}

#[test]
fn source_copy_binds_visible_row_and_exact_marks() {
    let root = std::env::temp_dir().join(format!("obtainium-source-copy-{}", crate::run_id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("apps.json");
    let curated = app("https://www.gimp.org/downloads/");
    let proven = app("qa/public-fixture");
    let unknown = app("qa/unproven-fixture");
    let private = app("appcast:https://internal.invalid/feed.xml");
    save(
        &path,
        &[
            curated.clone(),
            proven.clone(),
            unknown.clone(),
            private.clone(),
        ],
    )
    .unwrap();
    let before = std::fs::read(&path).unwrap();
    let window = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("Obtainium source copy QA fixture").as_ptr(),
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
    ui.layout();
    let highlight = |ui: &Ui, repo: &Repo| {
        let index = ui.tracked.iter().position(|a| &a.repo == repo).unwrap();
        let row = ui
            .app_rows
            .iter()
            .position(|row| row.app_index() == Some(index))
            .unwrap();
        assert_eq!(send(ui.h(APPS), LB_SETCURSEL, row, 0), row as isize);
    };
    let never_write = |_, _: &str| panic!("no clipboard write should be attempted");
    highlight(&ui, &proven.repo);
    ui.copy_source_urls_with(never_write);
    assert_eq!(ui.banner, NO_PUBLIC_PROOF);

    let metadata = br#"{"tag_name":"v2","draft":false,"prerelease":false,"assets":[]}"#;
    let license = br#"{"path":"LICENSE","html_url":"https://github.com/qa/public-fixture/blob/refs/tags/v2/LICENSE","license":{"spdx_id":"MIT"}}"#;
    let checked = checked_github_fixture(&proven.repo, metadata, license).unwrap();
    assert!(checked.license.is_some());
    ui.releases.insert(
        proven.repo.key(),
        Reply::new(
            SourceScope::new(&proven),
            Ok(ForegroundRelease::ordinary(checked)),
        ),
    );
    ui.selected = ui.tracked.iter().position(|a| a.repo == curated.repo);
    ui.copy_source_urls_with(|w, text| {
        assert_eq!(w, window);
        assert_eq!(text, "https://github.com/qa/public-fixture/releases");
        Ok(())
    });
    assert!(ui.banner.contains("Copied 1 source URL"));

    ui.marks = Some(Marks::default());
    for repo in [&curated.repo, &proven.repo, &private.repo] {
        highlight(&ui, repo);
        ui.toggle_marked_row();
    }
    ui.copy_source_urls_with(never_write);
    assert_eq!(ui.banner, NO_PUBLIC_PROOF);
    highlight(&ui, &private.repo);
    ui.toggle_marked_row();
    highlight(&ui, &unknown.repo); // Highlighting an unmarked row must not copy it.
    ui.command(APPS, LBN_SELCHANGE as u16);
    assert_eq!(control_text(ui.h(ALL)), "Mark row");
    let expected = format!(
        "{}\r\n{}",
        curated.repo.release_index(),
        proven.repo.release_index()
    );
    ui.copy_source_urls_with(|_, text| {
        assert_eq!(text, expected);
        Ok(())
    });
    assert!(ui.banner.contains("Copied 2 source URLs"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(ui.pending.is_none() && ui.install.is_none());
    if std::env::var("OBTAINIUM_QA_DISPOSABLE_CLIPBOARD").as_deref() == Ok("1") {
        let prior = unsafe { GetClipboardSequenceNumber() };
        ui.command(REMOVE, BN_CLICKED as u16);
        assert!(ui.banner.contains("Copied 2 source URLs"));
        assert_ne!(unsafe { GetClipboardSequenceNumber() }, prior);
        assert_ne!(
            unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) },
            0
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    if std::env::var_os("OBTAINIUM_QA_SHOW_SOURCE_COPY").is_some() {
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    unsafe {
        DestroyWindow(window);
    }
    drop(ui);
    std::fs::remove_dir_all(root).unwrap();
}

// Deliberately separate from automated native acceptance: an actual clipboard
// write replaces the prior contents. Run only in a disposable desktop.
#[test]
#[ignore = "replaces clipboard in a disposable desktop"]
fn source_copy_disposable_clipboard_write() {
    assert_eq!(
        std::env::var("OBTAINIUM_QA_DISPOSABLE_CLIPBOARD").as_deref(),
        Ok("1")
    );
    let window = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("Disposable clipboard").as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            200,
            100,
            null_mut(),
            null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    let prior = unsafe { GetClipboardSequenceNumber() };
    copy_unicode_text(
        window,
        "https://github.com/qa/fixture/releases\r\nhttps://www.gimp.org/downloads/",
    )
    .unwrap();
    assert_ne!(unsafe { GetClipboardSequenceNumber() }, prior);
    assert_ne!(
        unsafe { IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) },
        0
    );
    unsafe {
        DestroyWindow(window);
    }
}
