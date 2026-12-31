//! Authored pages shaped like the public markup.
use obtainium_windows::itch::{
    csrf_token, disposition_name, download_page, file_address, listing, project,
};

fn upload(name: &str, icon: &str, id: &str) -> String {
    format!(
        r#"<div class="upload"><a class="button download_btn" data-upload_id="{id}">Download</a>
        <div class="info_column"><div class="upload_name"><strong class="name" title="{name}">{name}</strong>
        <span class="download_platforms"><span class="icon {icon}"></span></span></div></div></div>"#
    )
}

fn page(body: &str) -> String {
    format!("<html><head><title>Tool by Someone</title></head><body>{body}</body></html>")
}

#[test]
fn only_windows_uploads_with_numeric_ids_are_listed() {
    let home = project("https://maker.itch.io/tool/devlog?x=1").unwrap();
    assert_eq!(home.as_str(), "https://maker.itch.io/tool");
    let files = [
        upload("tool.apk", "icon-android", "1"),
        upload("tool-win.zip", "icon-windows8", "2"),
        upload("tool.tar.gz", "icon-tux", "3"),
        upload("bad", "icon-windows8", "../4"),
        upload("Tool Setup.exe", "icon-windows8", "5"),
    ]
    .concat();
    let store = page(r#"<div class="page_widget">v1.2 and Version 1.10.1, v1.9</div>"#);
    let found = listing(&home, &store, &page(&files)).unwrap();
    assert_eq!(found.version, "1.10.1");
    assert_eq!(
        (found.title.as_str(), found.author.as_str()),
        ("Tool", "maker")
    );
    let ids: Vec<_> = found.uploads.iter().map(|u| u.id).collect();
    assert_eq!(ids, [2, 5]);
    let none = page(&upload("tool.apk", "icon-android", "1"));
    assert!(listing(&home, &store, &none).is_err());
}

#[test]
fn without_a_written_version_the_newest_update_date_is_used() {
    let home = project("https://maker.itch.io/tool").unwrap();
    let files = page(&upload("t.exe", "icon-windows8", "9"));
    let store = page(
        r#"<abbr title="29 July 2026 @ 14:00 UTC">a</abbr>
        <abbr title="02 December 2026 @ 16:16 UTC">b</abbr><abbr title="soon">c</abbr>
        <span class="on_follow"><span class="full_label">Follow The Maker</span></span>"#,
    );
    let found = listing(&home, &store, &files).unwrap();
    assert_eq!(found.version, "20261202");
    assert_eq!(found.author, "The Maker");
    let found = listing(&home, &page(""), &files).unwrap();
    assert_eq!(found.version, "latest");
}

#[test]
fn addresses_and_names_from_replies_are_checked() {
    for wrong in [
        "http://maker.itch.io/tool",
        "https://itch.io/tool",
        "https://a.b.itch.io/tool",
        "https://maker.itch.io/",
        "https://maker.itch.io.example/tool",
        "https://user@maker.itch.io/tool",
    ] {
        assert!(project(wrong).is_err(), "{wrong}");
    }
    let home = project("https://maker.itch.io/tool").unwrap();
    let ok = r#"{"url":"https://maker.itch.io/tool/download/token"}"#;
    assert!(download_page(&home, ok).is_ok());
    let away = r#"{"url":"https://files.example/x"}"#;
    assert!(download_page(&home, away).is_err());
    assert!(file_address(away).is_ok());
    for bad in [r#"{"url":"http://files.example/x"}"#, "{}", "no"] {
        assert!(file_address(bad).is_err(), "{bad}");
    }
    assert_eq!(
        disposition_name(r#"attachment; filename="Tool 1.0.zip""#).as_deref(),
        Some("Tool 1.0.zip")
    );
    for bad in ["attachment", r#"filename="..\x.exe""#, "filename=run.bat"] {
        assert_eq!(disposition_name(bad), None, "{bad}");
    }
    let token = r#"<input name="csrf_token" value="abc=="/>"#;
    assert_eq!(csrf_token(token).as_deref(), Some("abc=="));
    assert_eq!(csrf_token(r#"{"csrf_token":"q"}"#).as_deref(), Some("q"));
    assert_eq!(csrf_token("none"), None);
}
