use super::*;
fn menu_text(menu: HMENU, field: u32, flags: u32) -> String {
    let mut text = [0u16; 450];
    let len = unsafe { GetMenuStringW(menu, field, text.as_mut_ptr(), text.len() as i32, flags) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

#[test]
fn discovery_picker_stages_exact_candidate_without_adding_or_opening() {
    let profile = std::env::temp_dir().join(format!("obtainium-discovery-gui-{}", crate::run_id()));
    std::fs::create_dir(&profile).unwrap();
    let path = profile.join("apps.json");
    save(&path, &[]).unwrap();
    let before = std::fs::read(&path).unwrap();
    let empty =
        discovery::decode(br#"{"total_count":0,"incomplete_results":false,"items":[]}"#).unwrap();
    let empty = Picker::make(empty).unwrap();
    assert!(menu_text(empty.menu, 0, MF_BYPOSITION).contains("did not return matching"));
    let unsupported = discovery::decode(
        br#"{"total_count":1,"incomplete_results":false,"items":[{"full_name":"org/mixed","html_url":"https://github.com/org/mixed","private":false,"archived":false,"disabled":false,"fork":false,"license":null}]}"#,
    )
    .unwrap();
    let unsupported = Picker::make(unsupported).unwrap();
    assert!(
        menu_text(unsupported.menu, 0, MF_BYPOSITION).contains("None of these results matched")
    );
    let report = discovery::decode(br#"{
        "total_count":49,"incomplete_results":true,"items":[
          {"full_name":"First/Fixture","html_url":"https://github.com/First/Fixture","private":false,"fork":false,"archived":false,"disabled":false,"license":{"spdx_id":"MIT"}},
          {"full_name":"Other/Fixture","html_url":"https://github.com/Other/Fixture","private":false,"fork":false,"archived":false,"disabled":false,"license":{"spdx_id":"GPL-3.0"}}
        ]
    }"#).unwrap();
    let picker = Picker::make(report).unwrap();
    assert!(menu_text(picker.menu, 0, MF_BYPOSITION).contains("2 FOSS candidates"));
    assert!(menu_text(picker.menu, 1, MF_BYPOSITION).contains("Partial results"));
    assert!(
        menu_text(picker.menu, 2, MF_BYPOSITION)
            .contains("packages and release licenses were not checked")
    );
    assert_eq!(
        menu_text(picker.menu, u32::from(CANDIDATE + 1), MF_BYCOMMAND),
        "other/fixture   |   GPL-3.0"
    );
    let window = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("Obtainium source search QA fixture").as_ptr(),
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
    set_text(ui.h(INPUT), "fixture");
    assert!(!picker.choose(&mut ui, 0));
    assert!(!picker.choose(&mut ui, CANDIDATE + 2));
    assert_eq!(control_text(ui.h(INPUT)), "fixture");
    let command = if std::env::var_os("OBTAINIUM_QA_SHOW_DISCOVERY").is_some() {
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        let chosen = picker.popup(window, ui.h(INPUT));
        assert_eq!(
            chosen,
            CANDIDATE + 1,
            "choose Other/Fixture in the visual fixture"
        );
        chosen
    } else {
        CANDIDATE + 1
    };
    assert!(picker.choose(&mut ui, command));
    assert_eq!(
        control_text(ui.h(INPUT)),
        "https://github.com/other/fixture"
    );
    assert!(control_text(ui.controls[18]).contains("Review it before adding"));
    assert!(ui.tracked.is_empty() && ui.pending.is_none() && ui.install.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    unsafe {
        DestroyWindow(window);
    }
    drop(ui);
    std::fs::remove_dir_all(profile).unwrap();
}

#[test]
fn discovery_worker_review_cancels_discards_stale_input_and_keeps_cooldown() {
    use obtainium_windows::{
        discovery::{self, SearchReply},
        github_metadata::Response,
    };
    use std::io::Cursor;
    use ureq::http::{HeaderMap, HeaderValue};

    let root = std::env::temp_dir().join(format!("obtainium-discovery-worker-{}", crate::run_id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("apps.json");
    save(&path, &[]).unwrap();
    let original = std::fs::read(&path).unwrap();
    let window = unsafe {
        CreateWindowExW(
            0,
            wide("STATIC").as_ptr(),
            wide("Obtainium search worker QA fixture").as_ptr(),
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
    let set_search = |ui: &mut Ui, text| {
        set_text(ui.h(INPUT), text);
        ui.command(INPUT, EN_CHANGE as u16);
    };
    let wait = |ui: &mut Ui| {
        let end = Instant::now() + Duration::from_secs(8);
        while ui.discovery.pending.is_some() && Instant::now() < end {
            ui.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ui.discovery.pending.is_none());
    };
    let send_report = |query: &Query, hold| -> SearchReply {
        discovery::search_with_input(query, Some(1000), |request| {
            assert_eq!(request.uri().host(), Some("api.github.com"));
            assert_eq!(request.uri().path(), "/search/repositories");
            let mut headers = HeaderMap::new();
            let status = if hold {
                headers.insert("retry-after", HeaderValue::from_static("120"));
                429
            } else {
                200
            };
            Ok(Response { status, headers, body: Cursor::new(br#"{"total_count":2,"incomplete_results":false,"items":[
                {"full_name":"First/Fixture","html_url":"https://github.com/First/Fixture","private":false,"fork":false,"archived":false,"disabled":false,"license":{"spdx_id":"MIT"}},
                {"full_name":"Other/Fixture","html_url":"https://github.com/Other/Fixture","private":false,"fork":false,"archived":false,"disabled":false,"license":{"spdx_id":"GPL-3.0"}}
            ]}"#.to_vec()) })
        })
    };
    set_search(&mut ui, "license:mit");
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    assert!(ui.discovery.pending.is_none());
    assert!(ui.banner.contains("plain search words"));

    let (go_tx, go_rx) = mpsc::channel();
    ui.discovery.transport = Some(Box::new(move |query| {
        go_rx.recv().unwrap();
        assert_eq!(query.terms(), "before");
        send_report(query, false)
    }));
    set_search(&mut ui, "before");
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    assert_eq!(unsafe { IsWindowEnabled(ui.h(SEARCH_GITHUB)) }, 0);
    set_search(&mut ui, "changed");
    set_search(&mut ui, "before");
    go_tx.send(()).unwrap();
    wait(&mut ui);
    assert!(ui.discovery.ready.is_none() && ui.banner.contains("previous query"));

    ui.discovery.transport = Some(Box::new(move |query| send_report(query, false)));
    set_search(&mut ui, "fixture");
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    wait(&mut ui);
    assert_eq!(control_text(ui.h(SEARCH_GITHUB)), "Search results…");
    ui.discovery.menu_selection = Some(0);
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    assert_eq!(control_text(ui.h(INPUT)), "fixture");
    assert!(ui.discovery.ready.is_some());
    if std::env::var_os("OBTAINIUM_QA_SHOW_DISCOVERY").is_some() {
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
    } else {
        ui.discovery.menu_selection = Some(CANDIDATE + 1);
    }
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    assert_eq!(
        control_text(ui.h(INPUT)),
        "https://github.com/other/fixture"
    );
    assert!(ui.tracked.is_empty() && ui.pending.is_none() && ui.install.is_none());

    let (go_tx, go_rx) = mpsc::channel();
    ui.discovery.transport = Some(Box::new(move |query| {
        go_rx.recv().unwrap();
        send_report(query, true)
    }));
    set_search(&mut ui, "quota");
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    set_search(&mut ui, "renamed");
    go_tx.send(()).unwrap();
    wait(&mut ui);
    assert!(ui.discovery.ready.is_none());
    ui.command(SEARCH_GITHUB, BN_CLICKED as u16);
    assert!(ui.banner.contains("No automatic retry"));
    assert!(ui.discovery.pending.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    unsafe {
        DestroyWindow(window);
    }
    drop(ui);
    std::fs::remove_dir_all(root).unwrap();
}
