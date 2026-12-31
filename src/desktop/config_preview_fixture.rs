//! Native proof of the read-only, redacted audit. Not linked into the app.
use super::*;
use obtainium_windows::{
    Forge,
    source_link::config_review::{Disposition, Review as ConfigReview, Source, review},
};

const TITLE: &str = "Android configuration compatibility preview";
const INTRO: &str = "Read-only preview. Nothing is added, changed or checked.";
const INTRO_ID: i32 = 501;
const BODY_ID: i32 = 502;

fn report(audit: &ConfigReview) -> String {
    let (source, exact_existing) = match audit.source {
        Source::Unsupported => ("Unsupported or unrecognized publisher URL", false),
        Source::Supported {
            forge,
            exact_existing,
        } => {
            let label = match forge {
                Forge::GitHub => "GitHub",
                Forge::GitLab => "GitLab",
                Forge::Codeberg => "Codeberg",
                Forge::SourceForge => "SourceForge",
                Forge::SourceHut => "SourceHut",
                Forge::Gimp => "GIMP",
                Forge::Vlc => "VLC",
                Forge::Krita => "Krita",
                Forge::Blender => "Blender",
                Forge::Itch => "itch.io",
                Forge::Appcast
                | Forge::Jenkins
                | Forge::Html
                | Forge::SelfGitLab
                | Forge::Forgejo => "Unsupported publisher URL",
            };
            (label, exact_existing)
        }
    };
    let mut lines = vec![
        format!("Source kind: {source}"),
        if exact_existing {
            "An exact URL match is already tracked. It will not be replaced.".into()
        } else {
            "No exact URL match is shown. The source has not been verified.".into()
        },
    ];
    for (status, title) in [
        (
            Disposition::WindowsAnalogue,
            "Windows counterparts (not applied)",
        ),
        (Disposition::RequiresReview, "Needs separate review"),
        (Disposition::AndroidOnly, "Android only"),
        (Disposition::Unmapped, "No Windows mapping in this build"),
        (Disposition::DefaultOrEmpty, "Empty or default"),
        (Disposition::WrongType, "Unexpected value type"),
        (Disposition::Redacted, "Hidden for privacy"),
    ] {
        let mut counts = std::collections::BTreeMap::new();
        for item in audit
            .fields
            .iter()
            .filter(|item| item.disposition == status)
        {
            *counts.entry(item.field).or_insert(0) += 1;
        }
        if !counts.is_empty() {
            lines.extend([String::new(), format!("{title}:")]);
            for (field, count) in counts {
                lines.push(if count == 1 {
                    format!("  {field}")
                } else {
                    format!("  {field} ({count})")
                });
            }
        }
    }
    lines.extend([
        String::new(),
        format!(
            "Unrecognized: {} share {}, {} {}. Names and values are hidden.",
            audit.unrecognized_root_fields,
            if audit.unrecognized_root_fields == 1 {
                "field"
            } else {
                "fields"
            },
            audit.unrecognized_settings,
            if audit.unrecognized_settings == 1 {
                "setting"
            } else {
                "settings"
            },
        ),
    ]);
    lines.join("\r\n")
}

#[repr(align(4))]
struct Template([u16; 128]);

fn template() -> Template {
    let mut tpl = Template([0; 128]);
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_SETFONT as u32;
    // Standard DLGTEMPLATE, followed by no menu, default dialog class,
    // title, then DS_SETFONT point size and face. WORD order is explicit.
    let words = [
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        30,
        30,
        388,
        255,
        0,
        0,
    ];
    tpl.0[..words.len()].copy_from_slice(&words);
    let title = wide(TITLE);
    let font = wide("Segoe UI");
    let end = words.len() + title.len();
    tpl.0[words.len()..end].copy_from_slice(&title);
    tpl.0[end] = 9;
    tpl.0[end + 1..end + 1 + font.len()].copy_from_slice(&font);
    tpl
}

type Bounds = (i32, i32, i32, i32);
fn child(window: HWND, class: &str, id: i32, text: &str, style: u32, bounds: Bounds) -> HWND {
    let (x, y, w, h) = bounds;
    let mut px = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    let edit = class == "EDIT";
    unsafe {
        if MapDialogRect(window, &mut px) == 0 {
            return null_mut();
        }
        let control = CreateWindowExW(
            if edit { WS_EX_CLIENTEDGE } else { 0 },
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            px.left,
            px.top,
            px.right - px.left,
            px.bottom - px.top,
            window,
            id as usize as HMENU,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if !control.is_null() {
            send(
                control,
                WM_SETFONT,
                send(window, WM_GETFONT, 0, 0) as WPARAM,
                0,
            );
        }
        control
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> isize {
    match message {
        WM_INITDIALOG => {
            // The owned text buffer lives for the synchronous creation call.
            let body = unsafe { &*(lp as *const String) };
            child(window, "STATIC", INTRO_ID, INTRO, 0, (8, 8, 370, 16));
            let box_style =
                WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32;
            let edit = child(window, "EDIT", BODY_ID, body, box_style, (8, 28, 372, 197));
            let close = child(
                window,
                "BUTTON",
                IDOK,
                "Close",
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                (326, 231, 54, 16),
            );
            send(window, DM_SETDEFID, IDOK as usize, 0);
            send(edit, EM_SETSEL, 0, 0);
            unsafe {
                SetFocus(close);
            }
            0
        }
        WM_COMMAND if matches!(wp as u16 as i32, IDOK | IDCANCEL) => {
            unsafe {
                DestroyWindow(window);
            }
            1
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(window);
            }
            1
        }
        _ => 0,
    }
}

fn open(audit: &ConfigReview) -> HWND {
    let body = report(audit);
    let tpl = template();
    unsafe {
        CreateDialogIndirectParamW(
            GetModuleHandleW(std::ptr::null()),
            tpl.0.as_ptr().cast(),
            null_mut(),
            Some(procedure),
            (&body as *const String) as LPARAM,
        )
    }
}

#[test]
fn config_preview_is_read_only_and_redacted() {
    let candidate: Tracked =
        serde_json::from_value(serde_json::json!({"repo":Repo::parse("qa/example").unwrap()}))
            .unwrap();
    let original = candidate.clone();
    let settings = serde_json::json!({
        "includePrereleases":true, "fallbackToOlderReleases":true, "apkFilterRegEx":"SYNTHETIC-FILTER-HIDDEN",
        "useLatestAssetDateAsReleaseDate":true, "headers":{"Authorization":"SYNTHETIC-TOKEN-HIDDEN"},
        "SYNTHETIC-UNKNOWN-KEY-HIDDEN":"SYNTHETIC-UNKNOWN-VALUE-HIDDEN"
    });
    let data = serde_json::json!({
        "id":"synthetic.private.android", "url":"https://github.com/qa/example", "name":"SYNTHETIC-NAME-HIDDEN",
        "preferredApkIndex":2, "additionalSettings":settings.to_string()
    });
    let component: String = data
        .to_string()
        .bytes()
        .map(|byte| format!("%{byte:02X}"))
        .collect();
    let audit = review(
        &format!("https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/{component}"),
        std::slice::from_ref(&candidate),
    )
    .unwrap();
    let window = open(&audit);
    assert!(!window.is_null());
    assert_eq!(control_text(window), TITLE);
    let intro = unsafe { GetDlgItem(window, INTRO_ID) };
    let edit = unsafe { GetDlgItem(window, BODY_ID) };
    let close = unsafe { GetDlgItem(window, IDOK) };
    assert_eq!(control_text(intro), INTRO);
    assert_eq!(control_text(close), "Close");
    assert_eq!(send(window, DM_GETDEFID, 0, 0) as u16, IDOK as u16);
    assert_ne!(unsafe { GetWindowLongW(edit, GWL_STYLE) } & ES_READONLY, 0);
    let body = control_text(edit);
    for element in [
        "GitHub",
        "already tracked",
        "Windows counterparts",
        "Include prereleases",
        "Needs separate review",
        "Older release fallback",
        "Preferred APK index",
        "No Windows mapping",
        "Hidden for privacy",
        "0 share fields, 1 setting",
    ] {
        assert!(body.contains(element), "missing preview text: {element}");
    }
    for token in [
        "SYNTHETIC-",
        "Authorization",
        "github.com/qa/example",
        "synthetic.private.android",
        "redirect?r=",
    ] {
        assert!(!body.contains(token));
    }
    assert_eq!(candidate, original);
    if std::env::var_os("OBTAINIUM_QA_SHOW_CONFIG_PREVIEW").is_some() {
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    send(window, WM_COMMAND, IDOK as usize, 0);
    assert_eq!(unsafe { IsWindow(window) }, 0);
    let window = open(&audit);
    assert!(!window.is_null());
    send(window, WM_COMMAND, IDCANCEL as usize, 0);
    assert_eq!(unsafe { IsWindow(window) }, 0);
}
