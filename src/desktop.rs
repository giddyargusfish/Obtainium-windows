use crate::platform;
use obtainium_windows::{
    InstalledApp, Repo, Tracked, age_preferences, background, check_preferences,
    compat::{Device, PackageAction, package_action, recommend},
    foreground_release::{ForegroundRelease, View as ReleaseView},
    installed::{MSI_FAMILY_PREFIX, MSIX_FAMILY_PREFIX, msi_upgrade_code, msix_family_name},
    load,
    organization::{format_categories, parse_categories, valid_name},
    release_age::AgeStatus,
    release_binding::{Reply, Review, SourceScope},
    resolve_installed, save, source_link,
    source_policy::{CheckedRelease, latest_checked},
    translation, versioning,
    view::{self, Collapsed, Group, Marks, ReleaseFacts, Row, Settings, Sort},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Arc, mpsc},
    time::SystemTime,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::*, SystemServices::SS_ICON, Threading::*},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::{Dialogs::*, *},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

const TITLE: &str = "Obtainium for Windows";
const INPUT: u16 = 101;
const ADD: u16 = 102;
const APPS: u16 = 103;
const CHECK: u16 = 104;
const ALL: u16 = 105;
const REMOVE: u16 = 106;
const ASSETS: u16 = 107;
const DOWNLOAD: u16 = 108;
const RELEASE: u16 = 109;
const RECORD: u16 = 110;
const LINK: u16 = 111;
const REFRESH_INSTALLED: u16 = 112;
const UNLINK: u16 = 113;
const APP_OPTIONS: u16 = 114;
const NOTES: u16 = 115;
const NOTES_TEXT: u16 = 116;
const LIBRARY: u16 = 117;
const FILTER_APPS: u16 = 118;
const CLEAR_FILTER: u16 = 119;
const LIST_VIEW: u16 = 120;
const BACKGROUND: u16 = 121;
const MULTI: u16 = 122;
const SEARCH_GITHUB: u16 = 123;
const WORK_READY: u32 = WM_APP + 1;

#[derive(Clone, Copy)]
enum EditingRule {
    Release,
    Package,
    MsiFamily,
    MsixFamily,
    Categories,
    DisplayName,
    AuthorLabel,
}

type Results = mpsc::Receiver<(String, Reply<ForegroundRelease>)>;
type EmitCheck<'a> = dyn FnMut(usize, Result<ForegroundRelease, String>) -> bool + 'a;
type InstallResult = (Review, Result<platform::Staged, String>);
type BackgroundCheck = mpsc::Receiver<Result<Option<background::Snapshot>, String>>;
type InstalledLookup = mpsc::Receiver<(Repo, Result<InstalledApp, String>)>;

const READY: &str = "Ready";
const READING_INSTALLED: &str = "Reading installed versions from Windows…";

struct Ui {
    window: HWND,
    controls: Vec<HWND>,
    fonts: Vec<HFONT>,
    path: Option<PathBuf>,
    tracked: Vec<Tracked>,
    releases: HashMap<String, Reply<ForegroundRelease>>,
    // No production age settings or transport are connected. Test fixtures
    // supply a local policy and authored results through the worker boundary.
    age_preferences: Option<Arc<age_preferences::Preferences>>,
    age_profile_blocked: bool,
    package_rows_ok: Cell<bool>,
    selected: Option<usize>,
    pending: Option<Results>,
    inventory: Option<mpsc::Receiver<Vec<InstalledApp>>>,
    installed_lookup: Option<InstalledLookup>,
    completed: usize,
    discarded: usize,
    total: usize,
    banner: String,
    device: Device,
    installed: Vec<InstalledApp>,
    choosing_installed: bool,
    showing_notes: bool,
    showing_background: bool,
    background_report: Option<background::Snapshot>,
    background_worker: Option<BackgroundCheck>,
    check_preferences: Option<check_preferences::Preferences>,
    discovery: discovery_ui::SearchState,
    app_rows: Vec<Row>,
    app_extent: Cell<Option<i32>>,
    collapsed: Collapsed,
    initial_group_state: bool,
    marks: Option<Marks>,
    view: Settings,
    view_writable: bool,
    app_filter: String,
    editing_rule: Option<EditingRule>,
    install: Option<mpsc::Receiver<InstallResult>>,
    #[cfg(all(test, feature = "qa-fixtures"))]
    fixture_no_io: bool,
}

thread_local! {
    static APP: RefCell<Option<Ui>> = const { RefCell::new(None) };
    static DEFERRED_WORK: Cell<bool> = const { Cell::new(false) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn set_text(handle: HWND, s: &str) {
    unsafe {
        SetWindowTextW(handle, wide(s).as_ptr());
    }
}
fn msg(window: HWND, text: &str, style: MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(window, wide(text).as_ptr(), wide(TITLE).as_ptr(), style) }
}
fn send(handle: HWND, command: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { SendMessageW(handle, command, wp, lp) }
}
fn selected(handle: HWND) -> Option<usize> {
    usize::try_from(send(handle, LB_GETCURSEL, 0, 0)).ok()
}
fn list_add(handle: HWND, value: &str) {
    send(handle, LB_ADDSTRING, 0, wide(value).as_ptr() as LPARAM);
}
fn insert_app_rows<T>(rows: &[T], mut insert: impl FnMut(&T) -> isize) -> bool {
    rows.iter()
        .enumerate()
        .all(|(index, row)| insert(row) == index as isize)
}

struct ListRedraw(HWND, bool);
impl ListRedraw {
    fn pause(list: HWND) -> Self {
        // WM_SETREDRAW may change WS_VISIBLE. Don't enable an intentionally
        // hidden child by sending it an unmatched TRUE on drop.
        let visible = unsafe { GetWindowLongPtrW(list, GWL_STYLE) } as u32 & WS_VISIBLE != 0;
        if visible {
            send(list, WM_SETREDRAW, 0, 0);
        }
        Self(list, visible)
    }
}
impl Drop for ListRedraw {
    fn drop(&mut self) {
        if self.1 {
            send(self.0, WM_SETREDRAW, 1, 0);
            unsafe {
                RedrawWindow(
                    self.0,
                    std::ptr::null(),
                    null_mut(),
                    RDW_ERASE | RDW_FRAME | RDW_INVALIDATE | RDW_ALLCHILDREN,
                );
            }
        }
    }
}

fn control_text(handle: HWND) -> String {
    let mut text = [0u16; 4097];
    let len = unsafe { GetWindowTextW(handle, text.as_mut_ptr(), text.len() as i32) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

fn file_dialog(owner: HWND, save: bool, portable: bool) -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    let mut path = [0u16; 4096];
    if save {
        let name = wide("Obtainium-apps.json");
        path[..name.len()].copy_from_slice(&name);
    }
    let filter = wide(if portable {
        "Windows executable (*.exe)\0*.exe\0"
    } else {
        "JSON backup (*.json)\0*.json\0"
    });
    let extension = wide(if portable { "exe" } else { "json" });
    let title = wide(if portable {
        "Choose a local portable executable"
    } else if save {
        "Export Obtainium sources"
    } else {
        "Import Obtainium sources"
    });
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrDefExt: extension.as_ptr(),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_DONTADDTORECENT
            | OFN_PATHMUSTEXIST
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let accepted = unsafe {
        if save {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        }
    };
    if accepted == 0 {
        return None;
    }
    let len = path.iter().position(|u| *u == 0)?;
    Some(PathBuf::from(OsString::from_wide(&path[..len])))
}

impl Ui {
    fn new(window: HWND) -> Self {
        let path = std::env::var_os("LOCALAPPDATA").map(|root| {
            PathBuf::from(root)
                .join("ObtainiumNative")
                .join("apps.json")
        });
        Self::open_profile(window, path)
    }

    fn open_profile(window: HWND, path: Option<PathBuf>) -> Self {
        let device = platform::device();
        let (path, tracked, mut banner) = match path {
            Some(path) => match load(&path) {
                Ok(tracked) => {
                    let prior = path.parent().and_then(background::read_snapshot);
                    let count = prior
                        .as_ref()
                        .map_or(0, |r| background::differences(r, &tracked));
                    let banner = if count > 0 {
                        format!(
                            "Saved background check: {count} changed publisher tag(s). Open Checks for details."
                        )
                    } else {
                        READY.into()
                    };
                    (Some(path), tracked, banner)
                }
                Err(error) => (None, vec![], format!("Read-only: {error}")),
            },
            None => (
                None,
                vec![],
                "Read-only: Windows did not provide LOCALAPPDATA.".into(),
            ),
        };
        let (view, view_writable) = match path.as_deref().and_then(Path::parent) {
            Some(folder) => match Settings::read(folder) {
                Ok(settings) => (settings, true),
                Err(error) => {
                    banner = format!(
                        "{error} Using the default list view without overwriting the file."
                    );
                    (Settings::default(), false)
                }
            },
            None => (Settings::default(), false),
        };
        let check_preferences = path.as_deref().and_then(Path::parent).and_then(|folder| {
            match check_preferences::Preferences::read(folder) {
                Ok(preferences) => Some(preferences),
                Err(error) => {
                    banner = format!("{error} Check on open is off.");
                    None
                }
            }
        });
        let mut ui = Self {
            window,
            controls: vec![],
            fonts: vec![],
            path,
            tracked,
            releases: HashMap::new(),
            age_preferences: None,
            age_profile_blocked: false,
            package_rows_ok: Cell::new(false),
            selected: None,
            pending: None,
            inventory: None,
            installed_lookup: None,
            completed: 0,
            discarded: 0,
            total: 0,
            banner,
            device,
            installed: vec![],
            choosing_installed: false,
            showing_notes: false,
            showing_background: false,
            background_report: None,
            discovery: discovery_ui::SearchState::default(),
            background_worker: None,
            check_preferences,
            app_rows: vec![],
            app_extent: Cell::new(None),
            collapsed: Collapsed::default(),
            initial_group_state: false,
            marks: None,
            view,
            view_writable,
            app_filter: String::new(),
            editing_rule: None,
            install: None,
            #[cfg(all(test, feature = "qa-fixtures"))]
            fixture_no_io: false,
        };
        let static_style = WS_VISIBLE | WS_CHILD;
        let tab = static_style | WS_TABSTOP;
        let list_style =
            tab | WS_VSCROLL | WS_HSCROLL | LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32;
        ui.control("STATIC", TITLE, 0, static_style, 0);
        ui.control(
            "STATIC",
            "Track releases directly from the publisher.",
            0,
            static_style,
            0,
        );
        ui.control(
            "STATIC",
            "Open-source release URL, or project name to search on GitHub",
            0,
            static_style,
            0,
        );
        ui.control(
            "EDIT",
            "",
            INPUT,
            tab | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
        );
        ui.control("BUTTON", "Add source", ADD, tab, 0);
        ui.control("STATIC", "Tracked apps", 0, static_style, 0);
        ui.control("LISTBOX", "", APPS, list_style, WS_EX_CLIENTEDGE);
        ui.control("BUTTON", "Check selected", CHECK, tab, 0);
        ui.control("BUTTON", "Check all", ALL, tab, 0);
        ui.control("BUTTON", "Remove selected", REMOVE, tab, 0);
        ui.control("STATIC", "Release details", 0, static_style, 0);
        ui.control("STATIC", "", 0, static_style, 0);
        ui.control("STATIC", "", 0, static_style, 0);
        ui.control("STATIC", "Windows packages", 0, static_style, 0);
        ui.control("LISTBOX", "", ASSETS, list_style, WS_EX_CLIENTEDGE);
        ui.control("BUTTON", "Review download…", DOWNLOAD, tab, 0);
        ui.control("BUTTON", "Release page", RELEASE, tab, 0);
        ui.control("BUTTON", "Record installed tag…", RECORD, tab, 0);
        ui.control("STATIC", "", 0, static_style, 0);
        ui.control("STATIC", &ui.device.description(), 0, static_style, 0);
        ui.control("BUTTON", "Link installed app…", LINK, tab, 0);
        ui.control("BUTTON", "Refresh installed", REFRESH_INSTALLED, tab, 0);
        ui.control("BUTTON", "Unlink", UNLINK, tab, 0);
        ui.control("BUTTON", "Options…", APP_OPTIONS, tab, 0);
        ui.control("BUTTON", "Release notes", NOTES, tab, 0);
        ui.control(
            "EDIT",
            "",
            NOTES_TEXT,
            WS_CHILD
                | WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_READONLY as u32
                | ES_AUTOVSCROLL as u32,
            WS_EX_CLIENTEDGE,
        );
        ui.control("STATIC", "", 0, static_style | SS_ICON, 0);
        let icon = unsafe {
            LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                std::ptr::without_provenance::<u16>(1),
                IMAGE_ICON,
                32,
                32,
                LR_SHARED,
            )
        };
        if !icon.is_null() {
            send(ui.controls[26], STM_SETICON, icon as usize, 0);
        }
        ui.control("BUTTON", "Import / export…", LIBRARY, tab, 0);
        ui.control(
            "EDIT",
            "",
            FILTER_APPS,
            tab | ES_AUTOHSCROLL as u32,
            WS_EX_CLIENTEDGE,
        );
        ui.control("BUTTON", "Clear", CLEAR_FILTER, tab, 0);
        ui.control("BUTTON", "List view…", LIST_VIEW, tab, 0);
        ui.control("BUTTON", "Checks…", BACKGROUND, tab, 0);
        ui.control("BUTTON", "Select several", MULTI, tab, 0);
        ui.control("BUTTON", "Search GitHub", SEARCH_GITHUB, tab, 0);
        send(
            ui.h(FILTER_APPS),
            EM_SETCUEBANNER,
            1,
            wide("Filter tracked apps").as_ptr() as LPARAM,
        );
        send(ui.h(FILTER_APPS), EM_SETLIMITTEXT, 240, 0);
        unsafe {
            SetWindowPos(
                ui.h(FILTER_APPS),
                ui.controls[5],
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            SetWindowPos(
                ui.h(CLEAR_FILTER),
                ui.h(FILTER_APPS),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        if ui.tracked.iter().any(|x| x.installed.is_some()) {
            ui.refresh_inventory();
        }
        send(ui.h(INPUT), EM_SETLIMITTEXT, 4096, 0);
        send(ui.h(NOTES_TEXT), EM_SETLIMITTEXT, 1024 * 1024, 0);
        ui.apply_fonts();
        ui.selected = (!ui.tracked.is_empty()).then_some(0);
        ui.refresh_list();
        ui
    }

    fn h(&self, id: u16) -> HWND {
        unsafe { GetDlgItem(self.window, i32::from(id)) }
    }
    fn control(&mut self, class: &str, caption: &str, id: u16, style: u32, ex: u32) {
        let handle = unsafe {
            CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(caption).as_ptr(),
                style,
                0,
                0,
                1,
                1,
                self.window,
                id as usize as HMENU,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        self.controls.push(handle);
    }

    fn dpi(&self) -> i32 {
        unsafe { GetDpiForWindow(self.window).max(96) as i32 }
    }
    fn apply_fonts(&mut self) {
        let dpi = self.dpi();
        let fonts: Vec<_> = [(15, FW_NORMAL), (28, FW_SEMIBOLD), (17, FW_SEMIBOLD)]
            .into_iter()
            .map(|(size, weight)| unsafe {
                CreateFontW(
                    -size * dpi / 96,
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    wide("Segoe UI").as_ptr(),
                )
            })
            .collect();
        for (index, &handle) in self.controls.iter().enumerate() {
            let font = match index {
                0 => fonts[1],
                5 | 10 | 13 => fonts[2],
                _ => fonts[0],
            };
            send(handle, WM_SETFONT, font as usize, 1);
        }
        for font in self.fonts.drain(..) {
            unsafe {
                DeleteObject(font);
            }
        }
        self.fonts = fonts;
        self.app_extent.set(None);
    }

    fn layout(&self) {
        let mut rc = RECT::default();
        unsafe {
            GetClientRect(self.window, &mut rc);
        }
        let dpi = self.dpi();
        let w = rc.right * 96 / dpi;
        let h = rc.bottom * 96 / dpi;
        let content_w = (w - 48).max(500);
        let side = (content_w / 3).clamp(220, 365);
        let right = 24 + side + 24;
        let detail = content_w - side - 24;
        let buttons = h - 116;
        let boxes = [
            (68, 17, content_w - 44, 38),
            (24, 57, content_w, 25),
            (24, 93, content_w, 22),
            (24, 115, content_w - 262, 31),
            (24 + content_w - 126, 114, 126, 33),
            (24, 168, side - 112, 24),
            (24, 231, side, (buttons - 240).max(49)),
            (24, buttons, (side - 8) / 2, 31),
            (24 + (side + 8) / 2, buttons, (side - 8) / 2, 31),
            (24, buttons + 37, (side - 8) / 2, 30),
            (right, 168, detail, 25),
            (right, 199, detail, 27),
            (right, 226, detail, 68),
            (right, 303, detail, 26),
            (right, 334, detail, (buttons - 343).max(43)),
            (right, buttons, (detail - 8) / 2, 31),
            (right + (detail + 8) / 2, buttons, (detail - 8) / 2, 31),
            (right, buttons + 37, detail / 3, 30),
            (24, h - 46, content_w, 21),
            (24, h - 25, content_w, 21),
            (right + detail / 3 + 5, buttons + 37, detail / 3, 30),
            (
                right + 2 * detail / 3 + 10,
                buttons + 37,
                (detail - 2 * detail / 3 - 10).max(1),
                30,
            ),
            (right + (detail + 8) / 2, buttons, (detail - 8) / 2, 31),
            (24 + (side + 8) / 2, buttons + 37, (side - 8) / 2, 30),
            (right + detail - 135, 299, 135, 28),
            (right, 334, detail, (buttons - 343).max(43)),
            (24, 19, 36, 36),
            (24 + content_w - 140, 20, 140, 28),
            (24, 196, (side - 61).max(155), 28),
            (24 + side - 54, 196, 54, 28),
            (24 + content_w - 243, 20, 93, 28),
            (24 + content_w - 355, 20, 104, 28),
            (24 + side - 108, 161, 108, 28),
            (24 + content_w - 254, 114, 120, 33),
        ];
        for (&handle, (x, y, width, height)) in self.controls.iter().zip(boxes) {
            unsafe {
                MoveWindow(
                    handle,
                    x * dpi / 96,
                    y * dpi / 96,
                    width * dpi / 96,
                    height * dpi / 96,
                    1,
                );
            }
        }
        send(
            self.h(ASSETS),
            LB_SETHORIZONTALEXTENT,
            (detail * dpi / 96).max(930) as usize,
            0,
        );
        self.size_app_list();
        unsafe {
            RedrawWindow(
                self.window,
                std::ptr::null(),
                null_mut(),
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }

    fn current(&self) -> Option<&Tracked> {
        if self.showing_background || self.marks.is_some() {
            return None;
        }
        self.selected.and_then(|i| self.tracked.get(i))
    }
    fn release(&self) -> Option<&CheckedRelease> {
        self.visible_release(self.current()?)
            .map(|(checked, _)| checked)
    }
    fn visible_release(&self, app: &Tracked) -> Option<(&CheckedRelease, AgeStatus)> {
        self.release_result(app)?.as_ref().ok()?.checked(
            app,
            self.age_preferences.as_ref(),
            SystemTime::now(),
        )
    }
    fn release_result(&self, app: &Tracked) -> Option<&Result<ForegroundRelease, String>> {
        if self.age_profile_blocked {
            return None;
        }
        self.releases.get(&app.repo.key())?.for_source(app)
    }
    fn current_review_asset(&self, review: &Review) -> Option<&obtainium_windows::Asset> {
        if self.age_profile_blocked {
            return None;
        }
        let key = review.key();
        let app = self.tracked.iter().find(|app| app.repo.key() == key)?;
        let reply = self.releases.get(&key)?;
        let (checked, _) = reply.for_source(app)?.as_ref().ok()?.checked(
            app,
            self.age_preferences.as_ref(),
            SystemTime::now(),
        )?;
        let asset = checked.assets.get(review.position())?;
        (checked.license.is_some() && review.matches(app, reply, asset)).then_some(asset)
    }
    fn enable(&self, id: u16, enabled: bool) {
        unsafe {
            EnableWindow(self.h(id), i32::from(enabled));
        }
    }
    fn refresh_list(&mut self) {
        let list = self.h(APPS);
        let prior_row = selected(list);
        let prior_top = send(list, LB_GETTOPINDEX, 0, 0);
        let prior_group = prior_row
            .and_then(|i| self.app_rows.get(i))
            .filter(|row| row.app_index() == self.selected)
            .and_then(Row::group)
            .cloned();
        let prior_header = prior_row
            .and_then(|i| self.app_rows.get(i))
            .and_then(Row::header_key)
            .cloned();
        let mut view_rows = view::layout(&self.tracked, &self.app_filter, self.view, |item| {
            self.visible_release(item)
                .map_or_else(ReleaseFacts::default, |(release, age)| ReleaseFacts {
                    date: release.published.clone(),
                    tag_changed: age != AgeStatus::PublicationTimeUnknown
                        && release.license.is_some()
                        && item
                            .recorded_tag
                            .as_deref()
                            .is_some_and(|v| v != release.tag)
                        && item.skipped_tag.as_ref() != Some(&release.tag),
                })
        });
        if !self.initial_group_state && !self.tracked.is_empty() {
            self.initial_group_state = true;
            if self.view.collapse_groups_on_startup {
                self.collapsed.close_all(self.view.group, &view_rows.rows);
            }
        }
        if let Some(marks) = &mut self.marks {
            marks.prune_hidden(&view_rows.rows, &self.tracked);
        }
        self.collapsed
            .hide_closed_rows(self.view.group, &mut view_rows.rows);
        let labels: Vec<_> = view_rows
            .rows
            .iter()
            .map(|row| {
                let index = match row {
                    Row::Header {
                        name,
                        count,
                        collapsed,
                        ..
                    } => {
                        let label = if self.view.group == Group::Category {
                            "Category"
                        } else {
                            "Source"
                        };
                        let toggle = if *collapsed { "[+]" } else { "[-]" };
                        return wide(&format!("{toggle} {label}: {name} ({count})"));
                    }
                    Row::App { index, .. } => *index,
                };
                let item = &self.tracked[index];
                let key = item.repo.key();
                let mark = self.marks.as_ref().map_or("", |marks| {
                    if marks.contains(&key) { "[x] " } else { "[ ] " }
                });
                let pin = if item.pinned { "★ " } else { "" };
                let flag = match self.visible_release(item) {
                    Some((r, _)) if item.skipped_tag.as_ref() == Some(&r.tag) => "[Skipped]  ",
                    Some((r, age))
                        if age != AgeStatus::PublicationTimeUnknown
                            && item.recorded_tag.as_deref().is_some_and(|v| v != r.tag) =>
                    {
                        "[Tag differs]  "
                    }
                    _ if matches!(self.release_result(item), Some(Err(_))) => "[Check failed]  ",
                    _ => "",
                };
                let title = if item.labels.name.is_empty() {
                    item.repo.display_title()
                } else {
                    item.labels.name.clone()
                };
                let categories =
                    if item.labels.categories.is_empty() || self.view.group == Group::Category {
                        String::new()
                    } else {
                        format!("  [{}]", item.labels.categories.join(", "))
                    };
                let source = if title == key {
                    String::new()
                } else {
                    format!("  |  {key}")
                };
                let indent = if row.group().is_some() { "    " } else { "" };
                wide(&format!(
                    "{indent}{mark}{pin}{flag}{title}{categories}{source}"
                ))
            })
            .collect();
        let redraw = ListRedraw::pause(list);
        send(list, LB_RESETCONTENT, 0, 0);
        self.app_extent.set(None);
        let bytes = labels
            .iter()
            .map(|s| s.len().saturating_mul(2))
            .sum::<usize>();
        let _ = send(list, LB_INITSTORAGE, labels.len(), bytes as LPARAM);
        if !insert_app_rows(&labels, |line| {
            send(list, LB_ADDSTRING, 0, line.as_ptr() as LPARAM)
        }) {
            // A short list would make display offsets disagree with source
            // identities. Clear both rather than letting a command target
            // the wrong source; the persisted tracked list stays intact.
            send(list, LB_RESETCONTENT, 0, 0);
            self.app_rows.clear();
            self.app_extent.set(Some(0));
            self.selected = None;
            self.marks = None;
            self.showing_notes = false;
            self.banner =
                "Could not display the app list. Change the filter or reopen Obtainium.".into();
            set_text(self.controls[5], "Tracked apps");
            self.size_app_list();
            drop(redraw);
            self.refresh_detail();
            return;
        }
        self.app_rows = view_rows.rows;
        let next_row = self
            .selected
            .and_then(|i| view::find_app_row(&self.app_rows, i, prior_group.as_ref()));
        if next_row.is_none() {
            self.selected = None;
            self.showing_notes = false;
        }
        let next_row = next_row.or_else(|| {
            prior_header.as_ref().and_then(|key| {
                self.app_rows
                    .iter()
                    .position(|row| row.header_key() == Some(key))
            })
        });
        let count = if let Some(marks) = &self.marks {
            format!("Marked: {}", marks.len())
        } else if self.app_filter.trim().is_empty() {
            "Tracked apps".into()
        } else {
            format!(
                "Apps ({} of {})",
                view_rows.visible_apps,
                self.tracked.len()
            )
        };
        set_text(self.controls[5], &count);
        if let Some(position) = next_row {
            send(list, LB_SETCURSEL, position, 0);
            if self.marks.is_some() && prior_row == next_row && prior_top >= 0 {
                send(list, LB_SETTOPINDEX, prior_top as usize, 0);
            }
        }
        self.app_extent.set(self.measure_app_labels(labels));
        self.size_app_list();
        drop(redraw);
        self.refresh_detail();
    }
    fn measure_app_labels(&self, lines: impl IntoIterator<Item = Vec<u16>>) -> Option<i32> {
        let list = self.h(APPS);
        unsafe {
            let dc = GetDC(list);
            if dc.is_null() {
                return None;
            }
            let font = send(list, WM_GETFONT, 0, 0) as HGDIOBJ;
            let old = if font.is_null() {
                null_mut()
            } else {
                SelectObject(dc, font)
            };
            let mut width = 0;
            let padding = 12 * self.dpi() / 96;
            for line in lines {
                let len = line.len().saturating_sub(1);
                if !(1..=2048).contains(&len) {
                    continue;
                }
                let mut extent = SIZE::default();
                if GetTextExtentPoint32W(dc, line.as_ptr(), len as i32, &mut extent) != 0 {
                    width = width.max(extent.cx + padding);
                }
            }
            if !old.is_null() {
                SelectObject(dc, old);
            }
            ReleaseDC(list, dc);
            Some(width)
        }
    }
    fn size_app_list(&self) {
        let list = self.h(APPS);
        let width = self.app_extent.get().or_else(|| {
            // Resize uses the cached extent. Only a font change or an
            // unavailable initial device context needs the control readback.
            let lines = (0..self.app_rows.len()).filter_map(|position| {
                let len = send(list, LB_GETTEXTLEN, position, 0);
                if !(1..=2048).contains(&len) {
                    return None;
                }
                let mut line = vec![0u16; len as usize + 1];
                (send(list, LB_GETTEXT, position, line.as_mut_ptr() as LPARAM) == len)
                    .then_some(line)
            });
            self.measure_app_labels(lines)
        });
        self.app_extent.set(width);
        if let Some(width) = width {
            send(list, LB_SETHORIZONTALEXTENT, width as usize, 0);
        }
    }
    fn clear_filter(&mut self) {
        self.app_filter.clear();
        set_text(self.h(FILTER_APPS), "");
        self.refresh_list();
    }
    fn registry_entries(&self) -> impl Iterator<Item = &InstalledApp> {
        self.installed.iter().filter(|app| {
            !app.identity.id.starts_with(platform::PORTABLE_PREFIX)
                && !app.identity.id.starts_with(MSI_FAMILY_PREFIX)
                && !app.identity.id.starts_with(MSIX_FAMILY_PREFIX)
        })
    }
    fn refresh_detail(&self) {
        self.package_rows_ok.set(false);
        let packages = self.h(ASSETS);
        if let Some(marks) = &self.marks {
            set_text(self.controls[10], "Check several sources");
            set_text(
                self.controls[11],
                &format!("{} marked source(s)", marks.len()),
            );
            set_text(
                self.controls[12],
                "Press Space on an app to mark it or on a group heading to open or close it. Closing a group keeps its marks. Filtering out an app clears its mark. Checks read metadata only.",
            );
            set_text(self.controls[13], "Marked sources");
            let summary = marks
                .selected(&self.tracked)
                .map(|item| item.repo.key())
                .collect::<Vec<_>>()
                .join("\r\n");
            set_text(self.h(NOTES_TEXT), &summary);
            unsafe {
                ShowWindow(packages, SW_HIDE);
                ShowWindow(self.h(NOTES), SW_HIDE);
                ShowWindow(self.h(NOTES_TEXT), SW_SHOW);
            }
            self.refresh_actions();
            return;
        }
        set_text(self.controls[10], "Release details");
        unsafe {
            ShowWindow(self.h(NOTES), SW_SHOW);
        }
        if self.showing_background {
            self.show_background_detail(packages);
            return;
        }
        send(packages, LB_RESETCONTENT, 0, 0);
        let reading = self.showing_notes && !self.choosing_installed;
        unsafe {
            ShowWindow(self.h(ASSETS), if reading { SW_HIDE } else { SW_SHOW });
            ShowWindow(self.h(NOTES_TEXT), if reading { SW_SHOW } else { SW_HIDE });
        }
        if reading {
            let notes = self.release().map(|r| r.notes.as_str()).unwrap_or_default();
            let text = if notes.trim().is_empty() {
                "No release notes are available.".into()
            } else {
                notes.replace("\r\n", "\n").replace('\n', "\r\n")
            };
            set_text(self.h(NOTES_TEXT), &text);
        }
        set_text(
            self.controls[13],
            if self.choosing_installed {
                "Installed Windows apps"
            } else if reading {
                "Release notes"
            } else {
                "Windows packages"
            },
        );
        let (line, detail) = match self.current() {
            _ if self.choosing_installed => {
                for entry in self.registry_entries() {
                    let name = &entry.identity.name;
                    let publisher = &entry.identity.publisher;
                    let scope = entry.identity.id.split(':').next().unwrap_or_default();
                    list_add(
                        packages,
                        &format!(
                            "{name}   |   {}   |   {publisher}   |   {scope}",
                            entry.version
                        ),
                    );
                }
                (
                    "Link to a program already on this PC".into(),
                    if self.inventory.is_some() && self.installed.is_empty() {
                        "Reading installed apps from Windows…".into()
                    } else if self.installed.is_empty() {
                        "No readable installed programs were found.".into()
                    } else {
                        "Pick the exact program and publisher. Windows version and publisher tags are separate. Only supported registration formats can be compared.".into()
                    },
                )
            }
            None if selected(self.h(APPS))
                .and_then(|i| self.app_rows.get(i))
                .and_then(Row::header_key)
                .is_some() =>
            {
                (
                    "Group heading".into(),
                    "Press Space or Enter, or double-click the heading to open or close it.".into(),
                )
            }
            None => (
                "No source selected".into(),
                if self.app_filter.trim().is_empty() {
                    if self.tracked.is_empty() {
                        "Add an open-source project to track its latest release.".into()
                    } else {
                        "Select a tracked app to see its releases and options.".into()
                    }
                } else if self.app_rows.is_empty() {
                    "No tracked apps match this filter. Clear it to see all apps.".into()
                } else {
                    "Select a matching app to see its releases and options.".into()
                },
            ),
            Some(item) => {
                let recorded = item.recorded_tag.as_deref().unwrap_or("not recorded");
                let installed = match &item.installed {
                    None => "Installed version: link to a Windows app to detect it".into(),
                    Some(identity) if identity.id.starts_with(platform::PORTABLE_PREFIX) => {
                        match resolve_installed(identity, &self.installed) {
                            Some(entry) => format!(
                                "Portable file version: {} ({})",
                                entry.version, entry.identity.name
                            ),
                            None => "Portable file version: unavailable at the linked path".into(),
                        }
                    }
                    Some(identity) if identity.id.starts_with(MSI_FAMILY_PREFIX) => {
                        match resolve_installed(identity, &self.installed) {
                            Some(entry) => format!(
                                "Installed MSI version: {} ({})",
                                entry.version, entry.identity.name
                            ),
                            None => {
                                "Installed MSI version: unavailable or ambiguous for this family"
                                    .into()
                            }
                        }
                    }
                    Some(identity) if identity.id.starts_with(MSIX_FAMILY_PREFIX) => {
                        match resolve_installed(identity, &self.installed) {
                            Some(entry) => format!(
                                "Installed MSIX version: {} ({})",
                                entry.version, entry.identity.name
                            ),
                            None => {
                                "Installed MSIX version: unavailable or ambiguous for this family"
                                    .into()
                            }
                        }
                    }
                    Some(_) => match versioning::linked_entry(item, &self.installed) {
                        Some(entry) if !entry.version.is_empty() => format!(
                            "Installed version: {} ({})",
                            entry.version, entry.identity.name
                        ),
                        Some(_) => "Installed version: this Windows entry has no version".into(),
                        None => {
                            "Installed version: linked entry changed or is missing; link it again"
                                .into()
                        }
                    },
                };
                match self.release_result(item).map(|result| {
                    result.as_ref().map(|result| {
                        result.view(item, self.age_preferences.as_ref(), SystemTime::now())
                    })
                }) {
                    Some(Ok(ReleaseView::Ready(r, age))) => {
                        let recommended = if item.track_only
                            || r.license.is_none()
                            || !item.repo.forge().allows_installer()
                        {
                            None
                        } else {
                            recommend(&r.assets, &self.device)
                        };
                        let labels: Vec<_> = r
                            .assets
                            .iter()
                            .enumerate()
                            .filter(|_| !item.track_only && r.license.is_some())
                            .map(|(i, asset)| {
                                let prefix = if Some(i) == recommended {
                                    "Recommended: "
                                } else {
                                    ""
                                };
                                let label =
                                    package_action(item.repo.forge(), asset, &self.device).label();
                                wide(&format!("{prefix}{}   |   {label}", asset.description()))
                            })
                            .collect();
                        let rows_ok = insert_app_rows(&labels, |line| {
                            send(packages, LB_ADDSTRING, 0, line.as_ptr() as LPARAM)
                        });
                        self.package_rows_ok.set(rows_ok);
                        if !rows_ok {
                            send(packages, LB_RESETCONTENT, 0, 0);
                        } else if let Some(i) = recommended {
                            send(packages, LB_SETCURSEL, i, 0);
                        }
                        let state = if !rows_ok {
                            "Could not display the package list. Package actions are off."
                        } else if item.options.track_tags {
                            "Tracking repository tags, not release packages."
                        } else if item.track_only {
                            "Track only: package actions are disabled."
                        } else if r.license.is_none() {
                            "FOSS license evidence not found. Package actions are off; see Release notes."
                        } else if item.skipped_tag.as_ref() == Some(&r.tag) {
                            "You skipped this release."
                        } else if r.assets.is_empty() {
                            "No Windows package found."
                        } else if item.repo.forge().publisher_review().is_some() {
                            "Review on the publisher's site. In-app installation is not available."
                        } else if recommended.is_none() {
                            "No clear package match. Review the choices."
                        } else {
                            "Suggested using device and filename; confirm the publisher and installer."
                        };
                        let age_note = if age == AgeStatus::PublicationTimeUnknown {
                            "\r\nPublication time is unknown; the minimum age could not be verified."
                        } else {
                            ""
                        };
                        let comparison =
                            if r.license.is_some() && age != AgeStatus::PublicationTimeUnknown {
                                versioning::compare(item, &self.installed, &r.tag)
                                    .map(|result| format!("\r\n{}", result.label()))
                                    .unwrap_or_default()
                            } else {
                                String::new()
                            };
                        (
                            format!(
                                "{}: {}   {}",
                                if item.options.track_tags {
                                    "Selected tag"
                                } else if item.options.fallback_to_older_release
                                    || !item.options.release_filter.is_empty()
                                {
                                    "Selected release"
                                } else {
                                    "Latest release"
                                },
                                r.tag,
                                r.published
                            ),
                            format!(
                                "{installed}\r\nRecorded tag: {recorded}\r\n{state}{age_note}{comparison}"
                            ),
                        )
                    }
                    Some(Ok(ReleaseView::Held { title, message })) => (
                        title,
                        format!("{installed}\r\nRecorded tag: {recorded}\r\n{message}"),
                    ),
                    Some(Err(error)) => (item.repo.key(), format!("{installed}\r\n{error}")),
                    None => (
                        item.repo.key(),
                        format!(
                            "{installed}\r\nRecorded tag: {recorded}\r\nUse Check selected to fetch release details."
                        ),
                    ),
                }
            }
        };
        set_text(self.controls[11], &line);
        set_text(self.controls[12], &detail);
        self.refresh_actions();
    }
    fn refresh_actions(&self) {
        self.refresh_search_button();
        let idle = self.pending.is_none()
            && self.install.is_none()
            && self.installed_lookup.is_none()
            && self.background_worker.is_none();
        let current = self.current();
        let selected_app = current.is_some();
        let writable = self.path.is_some();
        let picking = self.choosing_installed;
        let editing = self.editing_rule.is_some();
        let selection = selected(self.h(ASSETS));
        let browsing = !picking && self.install.is_none() && !editing;
        set_text(
            self.h(MULTI),
            if self.marks.is_some() {
                "Done selecting"
            } else {
                "Select several"
            },
        );
        self.enable(
            MULTI,
            idle && browsing && !self.showing_background && !self.tracked.is_empty(),
        );
        self.enable(APPS, browsing);
        if let Some(marks) = &self.marks {
            let marked = self
                .selected
                .and_then(|i| self.tracked.get(i))
                .is_some_and(|item| marks.contains(&item.repo.key()));
            self.enable(FILTER_APPS, browsing);
            self.enable(CLEAR_FILTER, browsing && !self.app_filter.is_empty());
            self.enable(LIST_VIEW, browsing && self.view_writable);
            for id in [
                ADD,
                INPUT,
                BACKGROUND,
                LIBRARY,
                APP_OPTIONS,
                NOTES,
                ASSETS,
                DOWNLOAD,
                RELEASE,
                RECORD,
                LINK,
                REFRESH_INSTALLED,
                UNLINK,
            ] {
                self.enable(id, false);
            }
            set_text(self.h(REMOVE), "Copy marked URLs");
            self.enable(REMOVE, idle && browsing && !marks.is_empty());
            set_text(self.h(CHECK), "Check marked");
            set_text(self.h(ALL), if marked { "Unmark row" } else { "Mark row" });
            self.enable(CHECK, idle && !marks.is_empty());
            self.enable(ALL, idle && self.selected.is_some());
            set_text(self.controls[18], &self.banner);
            return;
        }
        set_text(self.h(REMOVE), "Remove selected");
        set_text(self.h(CHECK), "Check selected");
        set_text(self.h(ALL), "Check all");
        self.enable(ASSETS, true);
        self.enable(FILTER_APPS, browsing && !self.tracked.is_empty());
        self.enable(CLEAR_FILTER, browsing && !self.app_filter.is_empty());
        self.enable(LIST_VIEW, browsing && self.view_writable);
        self.enable(BACKGROUND, browsing && self.path.is_some());
        set_text(
            self.h(ADD),
            match self.editing_rule {
                Some(EditingRule::MsiFamily | EditingRule::MsixFamily) => "Look up family",
                Some(
                    EditingRule::Categories | EditingRule::DisplayName | EditingRule::AuthorLabel,
                ) => "Save label",
                Some(_) => "Save filter",
                None => "Add source",
            },
        );
        set_text(
            self.controls[2],
            match self.editing_rule {
                Some(EditingRule::Release) => {
                    "Release title or tag regex (empty clears, Esc cancels)"
                }
                Some(EditingRule::Package) => "Package filename regex (empty clears, Esc cancels)",
                Some(EditingRule::MsiFamily) => {
                    "Publisher’s MSI UpgradeCode GUID (not ProductCode; Esc cancels)"
                }
                Some(EditingRule::MsixFamily) => {
                    "Exact MSIX package family (name_publisherID; Esc cancels)"
                }
                Some(EditingRule::Categories) => {
                    "Categories (comma separated; quote a name containing a comma)"
                }
                Some(EditingRule::DisplayName) => {
                    "Display name (empty uses the source; Esc cancels)"
                }
                Some(EditingRule::AuthorLabel) => {
                    "Author label (for filtering; empty clears it; Esc cancels)"
                }
                None => "Open-source release URL, or project name to search on GitHub",
            },
        );
        self.enable(
            ADD,
            idle && writable && !picking && !self.showing_background,
        );
        self.enable(
            INPUT,
            idle && writable && !picking && !self.showing_background,
        );
        self.enable(CHECK, idle && selected_app && !picking && !editing);
        self.enable(
            ALL,
            idle && !self.tracked.is_empty() && !picking && !editing && !self.showing_background,
        );
        self.enable(
            REMOVE,
            idle && selected_app && writable && !picking && !editing,
        );
        self.enable(
            APP_OPTIONS,
            idle && selected_app && writable && !picking && !editing,
        );
        self.enable(
            NOTES,
            !picking && (self.showing_background || self.release().is_some()),
        );
        self.enable(LIBRARY, idle && !picking && !editing);
        set_text(
            self.h(NOTES),
            if self.showing_background {
                "Back to apps"
            } else if self.showing_notes {
                "Show packages"
            } else {
                "Release notes"
            },
        );
        self.enable(RELEASE, selected_app && !picking);
        self.enable(LINK, idle && selected_app && writable && !editing);
        self.enable(
            REFRESH_INSTALLED,
            idle && selected_app && !picking && !editing,
        );
        self.enable(
            UNLINK,
            idle && picking && current.is_some_and(|a| a.installed.is_some()),
        );
        unsafe {
            ShowWindow(self.h(RELEASE), if picking { SW_HIDE } else { SW_SHOW });
            ShowWindow(self.h(UNLINK), if picking { SW_SHOW } else { SW_HIDE });
        }
        let asset = self
            .release()
            .and_then(|r| selection.and_then(|i| r.assets.get(i)));
        let action = current
            .zip(asset)
            .map(|(app, asset)| package_action(app.repo.forge(), asset, &self.device));
        set_text(
            self.h(DOWNLOAD),
            if picking {
                "Use selected entry"
            } else {
                match action {
                    Some(PackageAction::Install(_)) => "Review installation…",
                    Some(PackageAction::ReviewPublisher(_)) => "Review on publisher site…",
                    Some(PackageAction::Incompatible) => "Show compatibility warning…",
                    _ if current
                        .is_some_and(|app| app.repo.forge().publisher_review().is_some()) =>
                    {
                        "Review on publisher site…"
                    }
                    _ => "Review download…",
                }
            },
        );
        set_text(
            self.h(LINK),
            if picking {
                "Back to packages"
            } else {
                "Link installed app…"
            },
        );
        self.enable(
            DOWNLOAD,
            idle && !editing
                && if picking {
                    writable && selection.is_some()
                } else {
                    self.package_rows_ok.get()
                        && asset.is_some()
                        && !self.showing_notes
                        && current.is_some_and(|a| !a.track_only)
                        && self.release().is_some_and(|r| r.license.is_some())
                },
        );
        self.enable(
            RECORD,
            idle && writable
                && !picking
                && self
                    .release()
                    .is_some_and(|r| current.and_then(|a| a.recorded_tag.as_ref()) != Some(&r.tag)),
        );
        set_text(self.controls[18], &self.banner);
    }
    fn commit(&mut self, rows: Vec<Tracked>) -> bool {
        if let Some(path) = &self.path {
            match save(path, &rows) {
                Ok(()) => {
                    self.tracked = rows;
                    return true;
                }
                Err(error) => {
                    msg(self.window, &error, MB_OK | MB_ICONERROR);
                }
            }
        }
        false
    }
    fn start(&mut self, repos: Vec<Tracked>) {
        if self.pending.is_some() || self.background_worker.is_some() || repos.is_empty() {
            return;
        }
        if self.age_profile_blocked
            || self.age_preferences.as_ref().is_some_and(|prefs| {
                repos
                    .iter()
                    .any(|app| !matches!(prefs.resolve(app), Ok(age_preferences::Resolution::Off)))
            })
        {
            self.banner = "The ordinary checker cannot apply the current minimum-age policy. No source was checked.".into();
            self.refresh_list();
            return;
        }
        #[cfg(all(test, feature = "qa-fixtures"))]
        assert!(
            !self.fixture_no_io,
            "GUI fixtures must not run a source check"
        );
        self.start_worker(repos, |rows, emit| {
            for (index, app) in rows.iter().enumerate() {
                let result =
                    latest_checked(&app.repo, &app.options).map(ForegroundRelease::ordinary);
                if !emit(index, result) {
                    return;
                }
            }
        });
    }

    // The channel owns the exact request scopes. The worker may emit at most
    // once for each index, and cannot supply another source's scope.
    fn start_worker(
        &mut self,
        repos: Vec<Tracked>,
        run: impl FnOnce(Vec<Tracked>, &mut EmitCheck<'_>) + Send + 'static,
    ) {
        if self.pending.is_some() || self.background_worker.is_some() || repos.is_empty() {
            return;
        }
        let mut scopes: Vec<_> = repos
            .iter()
            .map(|app| Some(SourceScope::new(app)))
            .collect();
        for scope in scopes.iter().flatten() {
            self.releases.remove(&scope.key());
        }
        let (tx, rx) = mpsc::channel();
        self.total = repos.len();
        self.completed = 0;
        self.discarded = 0;
        self.banner = format!("Checking {} source(s)…", self.total);
        self.pending = Some(rx);
        let target = self.window as usize;
        let folder = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(PathBuf::from);
        let worker = std::thread::Builder::new()
            .name("release-check".into())
            .spawn(move || {
                run(repos, &mut |index, result| {
                    let Some(scope) = scopes.get_mut(index).and_then(Option::take) else {
                        return false;
                    };
                    if tx.send((scope.key(), Reply::new(scope, result))).is_err() {
                        return false;
                    }
                    unsafe {
                        PostMessageW(target as HWND, WORK_READY, 0, 0);
                    }
                    true
                });
                drop(tx);
                unsafe {
                    PostMessageW(target as HWND, WORK_READY, 0, 0);
                }
                // If another check holds the lock, the sightings wait for the
                // next one. No screen reports a damaged history yet.
                if let Some(root) = folder {
                    let _ = platform::with_check_lock(|| {
                        obtainium_windows::file_history::record(&root)
                    });
                }
            });
        if worker.is_err() {
            self.pending = None;
            self.banner = "Could not start the release check.".into();
        }
        self.refresh_list();
    }
    fn refresh_inventory(&mut self) {
        if self.inventory.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let device = self.device.clone();
        let mut seen = std::collections::HashSet::new();
        let link_ids = self
            .tracked
            .iter()
            .filter_map(|a| a.installed.as_ref())
            .map(|id| &id.id)
            .filter(|id| {
                id.starts_with(platform::PORTABLE_PREFIX)
                    || id.starts_with(MSI_FAMILY_PREFIX)
                    || id.starts_with(MSIX_FAMILY_PREFIX)
            })
            .filter(|id| seen.insert(id.to_ascii_lowercase()))
            .take(200)
            .cloned()
            .collect::<Vec<_>>();
        let target = self.window as usize;
        if std::thread::Builder::new()
            .name("installed-app-scan".into())
            .spawn(move || {
                let mut results = platform::installed_apps(&device);
                results.extend(link_ids.iter().filter_map(|id| {
                    if let Some(path) = id.strip_prefix(platform::PORTABLE_PREFIX) {
                        platform::portable_app(std::path::Path::new(path)).ok()
                    } else if let Some(family) = id.strip_prefix(MSIX_FAMILY_PREFIX) {
                        platform::msix_family(family).ok()
                    } else {
                        let (code, _) = id.strip_prefix(MSI_FAMILY_PREFIX)?.split_once(':')?;
                        let app = platform::msi_family(code).ok()?;
                        app.identity.id.eq_ignore_ascii_case(id).then_some(app)
                    }
                }));
                let _ = tx.send(results);
                unsafe {
                    PostMessageW(target as HWND, WORK_READY, 0, 0);
                }
            })
            .is_ok()
        {
            self.inventory = Some(rx);
        } else {
            self.banner = "Could not read installed apps from Windows.".into();
        }
    }
    fn poll(&mut self) {
        self.poll_search();
        if let Some(worker) = &self.background_worker {
            let ready = match worker.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Background check stopped before finishing.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = ready {
                self.background_worker = None;
                match result {
                    Ok(Some(snapshot)) => {
                        self.banner =
                            "Check finished. Results saved; no package was downloaded or opened."
                                .into();
                        self.background_report = Some(snapshot);
                    }
                    Ok(None) => {
                        self.banner =
                            "A background check is already running in this Windows session.".into()
                    }
                    Err(error) => self.banner = error,
                }
                self.refresh_detail();
            }
        }
        if let Some(lookup) = &self.installed_lookup {
            match lookup.try_recv() {
                Ok((repo, result)) => {
                    self.installed_lookup = None;
                    self.finish_installed_lookup(repo, result);
                    self.refresh_detail();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.installed_lookup = None;
                    self.banner = "Could not read the requested version from Windows.".into();
                    self.refresh_actions();
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        if let Some(scan) = &self.inventory {
            match scan.try_recv() {
                Ok(rows) => {
                    self.inventory = None;
                    self.installed = rows;
                    // A finished scan is routine news. It only replaces a message
                    // that is equally routine, never an Add-link review, a saved
                    // check result or a read-only warning.
                    if (self.banner == READY || self.banner == READING_INSTALLED)
                        && self.install.is_none()
                        && self.pending.is_none()
                        && self.background_worker.is_none()
                        && !self.showing_background
                    {
                        self.banner = "Installed apps read from Windows.".into();
                    }
                    self.refresh_detail();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.inventory = None;
                    self.banner = "Could not read installed apps from Windows.".into();
                    self.refresh_actions();
                }
                _ => (),
            }
        }
        if let Some(worker) = &self.install {
            match worker.try_recv() {
                Ok((review, result)) => {
                    self.install = None;
                    self.banner = match result {
                        Ok(staged) if self.review_can_install(&review) => {
                            #[cfg(all(test, feature = "qa-fixtures"))]
                            assert!(
                                !self.fixture_no_io,
                                "GUI fixtures must not hand off a package"
                            );
                            platform::handoff(self.window, staged).into()
                        }
                        Ok(_) => "Package review is no longer current; nothing was opened.".into(),
                        Err(message) => message,
                    };
                    self.refresh_detail();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.install = None;
                    self.banner = "Download stopped; nothing was opened.".into();
                    self.refresh_actions();
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        let mut changed = false;
        if let Some(rx) = &self.pending {
            loop {
                match rx.try_recv() {
                    Ok((key, result)) => {
                        self.completed += 1;
                        if self
                            .tracked
                            .iter()
                            .any(|app| app.repo.key() == key && result.for_source(app).is_some())
                        {
                            self.releases.insert(key, result);
                        } else {
                            self.discarded += 1;
                        }
                        self.banner = format!(
                            "Checking sources: {} of {} complete",
                            self.completed, self.total
                        );
                        changed = true;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.pending = None;
                        self.banner = if self.completed == self.total {
                            if self.discarded > 0 {
                                format!(
                                    "Check finished. {} source result(s) no longer matched and were discarded.",
                                    self.discarded
                                )
                            } else if self.marks.is_some() {
                                format!(
                                    "Check finished: {} source(s). Exit selection to review details.",
                                    self.completed
                                )
                            } else {
                                format!(
                                    "Check finished: {} source(s). Select a source for details.",
                                    self.completed
                                )
                            }
                        } else {
                            "Release check stopped before finishing.".into()
                        };
                        changed = true;
                        break;
                    }
                }
            }
        }
        if changed {
            self.refresh_list();
        }
    }

    fn toggle_multi(&mut self) {
        if self.pending.is_some()
            || self.install.is_some()
            || self.background_worker.is_some()
            || self.installed_lookup.is_some()
            || self.editing_rule.is_some()
            || self.choosing_installed
            || self.showing_background
            || self.tracked.is_empty()
        {
            return;
        }
        if self.marks.take().is_some() {
            self.selected = None;
        } else {
            self.marks = Some(Marks::default());
        }
        self.showing_notes = false;
        self.refresh_list();
        unsafe {
            SetFocus(self.h(APPS));
        }
    }
    fn toggle_marked_row(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let row = selected(self.h(APPS));
        if let (Some(marks), Some(row)) = (&mut self.marks, row)
            && marks.toggle_row(&self.app_rows, row, &self.tracked)
        {
            self.refresh_list();
        }
    }
    fn toggle_group_row(&mut self) -> bool {
        if self.install.is_some() || self.choosing_installed || self.editing_rule.is_some() {
            return false;
        }
        let Some(key) = selected(self.h(APPS))
            .and_then(|i| self.app_rows.get(i))
            .and_then(Row::header_key)
            .cloned()
        else {
            return false;
        };
        self.selected = None;
        self.showing_notes = false;
        self.showing_background = false;
        self.collapsed.toggle(self.view.group, key);
        self.refresh_list();
        true
    }
    fn command(&mut self, id: u16, notice: u16) {
        if id == INPUT && notice == EN_CHANGE as u16 {
            self.discovery.invalidate();
            self.refresh_search_button();
        } else if id == SEARCH_GITHUB && notice == BN_CLICKED as u16 {
            self.search_command();
        } else if id == FILTER_APPS
            && notice == EN_CHANGE as u16
            && self.editing_rule.is_none()
            && !self.choosing_installed
            && self.install.is_none()
        {
            let query = control_text(self.h(FILTER_APPS));
            if self.app_filter != query {
                self.app_filter = query;
                self.refresh_list();
            }
        } else if id == APPS && notice == LBN_DBLCLK as u16 {
            self.toggle_group_row();
        } else if id == APPS && notice == LBN_SELCHANGE as u16 {
            self.selected = selected(self.h(APPS))
                .and_then(|position| self.app_rows.get(position).and_then(Row::app_index));
            self.showing_notes = false;
            self.showing_background = false;
            self.refresh_detail();
        } else if id == ASSETS && notice == LBN_SELCHANGE as u16 {
            self.refresh_actions();
        } else if notice == BN_CLICKED as u16 && self.install.is_none() {
            if self.marks.is_some() {
                match id {
                    MULTI => self.toggle_multi(),
                    REMOVE => self.copy_source_urls(),
                    ALL => self.toggle_marked_row(),
                    CHECK => {
                        if let Some(marks) = self.marks.as_ref() {
                            let rows = marks.selected(&self.tracked).cloned().collect();
                            self.start(rows);
                        }
                    }
                    LIST_VIEW if self.view_writable => self.list_view(),
                    CLEAR_FILTER => self.clear_filter(),
                    _ => (),
                }
                return;
            }
            match id {
                MULTI => self.toggle_multi(),
                CLEAR_FILTER if self.editing_rule.is_none() && !self.choosing_installed => {
                    self.clear_filter();
                    unsafe {
                        SetFocus(self.h(FILTER_APPS));
                    }
                }
                ADD if self.pending.is_none()
                    && self.background_worker.is_none()
                    && !self.showing_background
                    && self.path.is_some() =>
                {
                    if self.editing_rule.is_some() {
                        self.finish_rule();
                    } else {
                        self.add();
                    }
                }
                CHECK if self.pending.is_none() => {
                    if let Some(app) = self.current() {
                        self.start(vec![app.clone()]);
                    }
                }
                ALL if self.pending.is_none() && !self.showing_background => {
                    self.start(self.tracked.clone())
                }
                REMOVE
                    if self.pending.is_none()
                        && self.background_worker.is_none()
                        && !self.showing_background =>
                {
                    self.remove()
                }
                DOWNLOAD if self.pending.is_none() => {
                    if self.choosing_installed {
                        self.bind_installed();
                    } else {
                        self.download();
                    }
                }
                APP_OPTIONS
                    if self.pending.is_none()
                        && self.background_worker.is_none()
                        && !self.showing_background =>
                {
                    self.options()
                }
                BACKGROUND if self.editing_rule.is_none() && !self.choosing_installed => {
                    self.background_menu()
                }
                LIST_VIEW
                    if self.view_writable
                        && self.editing_rule.is_none()
                        && !self.choosing_installed =>
                {
                    self.list_view()
                }
                LIBRARY if self.pending.is_none() => self.library(),
                NOTES if !self.choosing_installed => {
                    if self.showing_background {
                        self.showing_background = false;
                    } else {
                        self.showing_notes = !self.showing_notes;
                    }
                    self.refresh_detail();
                }
                LINK if self.pending.is_none()
                    && self.background_worker.is_none()
                    && !self.showing_background =>
                {
                    self.showing_notes = false;
                    self.choosing_installed = !self.choosing_installed;
                    if self.choosing_installed {
                        self.refresh_inventory();
                    }
                    self.refresh_detail();
                }
                UNLINK if self.pending.is_none() && self.choosing_installed => {
                    if let Some(i) = self.selected {
                        let mut rows = self.tracked.clone();
                        rows[i].installed = None;
                        if self.commit(rows) {
                            self.choosing_installed = false;
                            self.banner = "Installed app unlinked. Nothing was uninstalled.".into();
                            self.refresh_detail();
                        }
                    }
                }
                REFRESH_INSTALLED if self.pending.is_none() => {
                    self.refresh_inventory();
                    self.banner = READING_INSTALLED.into();
                    self.refresh_detail();
                }
                RELEASE => {
                    if let Some(app) = self.current() {
                        self.open(&app.repo.release_index());
                    }
                }
                RECORD if self.pending.is_none() => self.record(),
                _ => (),
            }
        }
    }
    fn after_start(
        &mut self,
        startup_review: Option<Result<source_link::Preview, source_link::Error>>,
    ) {
        if let Some(review) = startup_review {
            self.stage_source_link(review);
        } else if self
            .check_preferences
            .is_some_and(|config| config.check_on_open)
        {
            self.start(self.tracked.clone());
        }
    }

    fn stage_source_link(&mut self, review: Result<source_link::Preview, source_link::Error>) {
        self.discovery.invalidate();
        match review {
            Ok(preview) if self.path.is_some() => {
                set_text(self.h(INPUT), preview.canonical());
                self.banner = if self.tracked.iter().any(|app| &app.repo == preview.repo()) {
                    "Link reviewed. This exact source is already tracked; nothing was changed."
                        .into()
                } else {
                    "Review the publisher URL, then choose Add source. Nothing was added or checked.".into()
                };
                unsafe {
                    SetFocus(self.h(INPUT));
                }
            }
            Ok(_) => self.banner = "The profile is read-only; this source was not added.".into(),
            Err(error) => self.banner = error.to_string(),
        }
        self.refresh_actions();
    }
    fn add(&mut self) {
        self.add_then(|ui, app| ui.start(vec![app]));
    }

    fn add_then(&mut self, on_added: impl FnOnce(&mut Ui, Tracked)) {
        self.discovery.invalidate();
        let raw = control_text(self.h(INPUT));
        if let Some(review) = source_link::review(&raw) {
            self.stage_source_link(review);
            return;
        }
        let repo = match Repo::parse(&raw) {
            Ok(repo) => repo,
            Err(e) => {
                msg(
                    self.window,
                    &format!(
                        "{e}\r\n\r\nGIMP: https://www.gimp.org/downloads/\r\nVLC: https://www.videolan.org/vlc/download-windows.html\r\nKrita: https://krita.org/en/download/\r\nBlender: https://www.blender.org/download/\r\nPublisher feed: appcast:https://publisher.example/updates.xml\r\nJenkins job: jenkins:https://ci.example/job/name"
                    ),
                    MB_OK | MB_ICONWARNING,
                );
                return;
            }
        };
        if let Some(i) = self.tracked.iter().position(|a| a.repo == repo) {
            self.selected = Some(i);
            self.banner = "This repository is already tracked.".into();
            self.clear_filter();
            return;
        }
        let mut rows = self.tracked.clone();
        rows.push(Tracked {
            repo: repo.clone(),
            recorded_tag: None,
            installed: None,
            skipped_tag: None,
            exclude_from_background: false,
            track_only: false,
            pinned: false,
            labels: Default::default(),
            options: Default::default(),
        });
        if self.commit(rows) {
            self.selected = Some(self.tracked.len() - 1);
            set_text(self.h(INPUT), "");
            self.clear_filter();
            unsafe {
                SetFocus(self.h(APPS));
            }
            if let Some(app) = self.current().cloned() {
                on_added(self, app);
            }
        }
    }
    fn remove(&mut self) {
        let Some(i) = self.selected else {
            return;
        };
        let key = self.tracked[i].repo.key();
        if msg(
            self.window,
            &format!("Stop tracking {key}? This won't uninstall anything."),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return;
        }
        let mut rows = self.tracked.clone();
        rows.remove(i);
        if self.commit(rows) {
            self.selected = self.tracked.len().checked_sub(1).map(|last| i.min(last));
            self.releases.remove(&key);
            self.banner = "Source removed.".into();
            self.refresh_list();
        }
    }
    fn record(&mut self) {
        let (Some(i), Some(release)) = (self.selected, self.release()) else {
            return;
        };
        let tag = release.tag.clone();
        let key = self.tracked[i].repo.key();
        if msg(
            self.window,
            &format!(
                "Record {tag} for {key}?\r\n\r\nOnly select Yes if you already installed this release. Obtainium has not verified an installation."
            ),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return;
        }
        let mut rows = self.tracked.clone();
        rows[i].recorded_tag = Some(tag);
        rows[i].skipped_tag = None;
        if self.commit(rows) {
            self.banner = "Tag recorded manually.".into();
            self.refresh_list();
        }
    }
    fn legacy_background_allowed(&self) -> bool {
        // Legacy snapshots do not record which local age policy they used.
        !self.age_profile_blocked && self.age_preferences.is_none()
    }
    fn show_background_detail(&self, packages: HWND) {
        let notes = self.h(NOTES_TEXT);
        unsafe {
            ShowWindow(packages, SW_HIDE);
            ShowWindow(notes, SW_SHOW);
        }
        set_text(self.controls[11], "Background checks");
        set_text(
            self.controls[12],
            "Check results only. This build does not schedule checks or send Windows notifications.",
        );
        set_text(
            self.controls[13],
            if self.legacy_background_allowed() {
                "Saved check report"
            } else {
                "Saved check report held"
            },
        );
        let mut report = if self.background_worker.is_some() {
            "Checking included sources now. Any report below is from the previous run.\n\n"
                .to_owned()
        } else {
            String::new()
        };
        if self.legacy_background_allowed() {
            match self.background_report.as_ref() {
            Some(snapshot) => report.push_str(&background::report(snapshot, &self.tracked, background::now())),
            None => report.push_str("No readable report is saved. Choose Checks > Run one check now to create one. Use Options on a tracked source to exclude it from these checks."),
        }
        } else {
            report.push_str("The ordinary background checker and its saved reports cannot apply the current minimum-age policy. No update hints are shown.");
        }
        set_text(notes, &report.replace('\n', "\r\n"));
        self.refresh_actions();
    }
    fn background_menu(&mut self) {
        let Some(folder) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let count = self
            .tracked
            .iter()
            .filter(|a| !a.exclude_from_background)
            .count();
        let enabled = self.legacy_background_allowed()
            && count > 0
            && self.background_worker.is_none()
            && self.pending.is_none()
            && self.installed_lookup.is_none()
            && self.install.is_none();
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let mut anchor = RECT::default();
        let chosen = unsafe {
            AppendMenuW(menu, MF_STRING, 1, wide("View saved check report").as_ptr());
            AppendMenuW(
                menu,
                MF_STRING | if enabled { 0 } else { MF_GRAYED },
                2,
                wide("Run one check now…").as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            let startup_flag = match self.check_preferences {
                None => MF_GRAYED,
                Some(config) if config.check_on_open => MF_CHECKED,
                Some(_) => 0,
            };
            AppendMenuW(
                menu,
                MF_STRING | startup_flag,
                3,
                wide("Check all when Obtainium opens…").as_ptr(),
            );
            GetWindowRect(self.h(BACKGROUND), &mut anchor);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.left,
                anchor.bottom,
                0,
                self.window,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            command
        };
        match chosen {
            1 => {
                self.background_report = self
                    .legacy_background_allowed()
                    .then(|| background::read_snapshot(&folder))
                    .flatten();
                self.showing_notes = false;
                self.showing_background = true;
                self.refresh_detail();
            }
            2 if enabled => {
                let text = format!(
                    "Run one check for {count} included source(s)?\r\n\r\nObtainium will request public release metadata and save a report on this PC. Excluded sources stay excluded. It will not download or open an installer, change installed versions, set a schedule or send a notification. Long checks may finish with a partial report."
                );
                if msg(
                    self.window,
                    &text,
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) != IDYES
                {
                    return;
                }
                self.background_report = background::read_snapshot(&folder);
                self.showing_notes = false;
                self.showing_background = true;
                let target = self.window as usize;
                let (tx, rx) = mpsc::channel();
                let worker = std::thread::Builder::new()
                    .name("background-report-check".into())
                    .spawn(move || {
                        let result = platform::background_check(&folder);
                        let _ = tx.send(result);
                        unsafe {
                            PostMessageW(target as HWND, WORK_READY, 0, 0);
                        }
                    });
                if worker.is_ok() {
                    self.background_worker = Some(rx);
                    self.banner = "Checking included sources for a local report…".into();
                } else {
                    self.banner = "Could not start the background check.".into();
                }
                self.refresh_detail();
            }
            3 => self.change_check_on_open(&folder),
            _ => (),
        }
    }
    fn change_check_on_open(&mut self, folder: &Path) {
        let Some(current) = self.check_preferences else {
            return;
        };
        let check_on_open = !current.check_on_open;
        if check_on_open
            && msg(
                self.window,
                "Check all sources the next time you open Obtainium and each time after?\r\n\r\nThis is the foreground Check all action. It requests release metadata for every tracked source, including sources excluded from background reports. Nothing is downloaded for installation or opened. It will not check while Obtainium is closed or enable Windows scheduling. Turn it off from Checks.",
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            ) != IDYES
        {
            return;
        }
        let next = check_preferences::Preferences { check_on_open };
        match next.write(folder) {
            Ok(()) => {
                self.check_preferences = Some(next);
                self.banner = if check_on_open {
                    "Check all on open is on. The next check starts when you reopen Obtainium."
                        .into()
                } else {
                    "Check all on open is off.".into()
                };
                self.refresh_actions();
            }
            Err(error) => {
                msg(self.window, &error, MB_OK | MB_ICONERROR);
            }
        }
    }
    fn list_view(&mut self) {
        let Some(folder) = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        for (id, text, checked) in [
            (1, "Sort by name", self.view.sort == Sort::Name),
            (2, "Sort by author", self.view.sort == Sort::Author),
            (3, "Sort by date added", self.view.sort == Sort::Added),
            (
                4,
                "Sort by release date",
                self.view.sort == Sort::ReleaseDate,
            ),
            (5, "Descending", self.view.descending),
            (0, "", false),
            (6, "No grouping", self.view.group == Group::None),
            (7, "Group by category", self.view.group == Group::Category),
            (8, "Group by source", self.view.group == Group::Source),
            (0, "", false),
            (
                11,
                "Collapse groups on startup",
                self.view.collapse_groups_on_startup,
            ),
            (0, "", false),
            (9, "Changed release tags first", self.view.changed_first),
            (
                10,
                "Apps without installed links last",
                self.view.unlinked_last,
            ),
        ] {
            unsafe {
                AppendMenuW(
                    menu,
                    if id == 0 {
                        MF_SEPARATOR
                    } else {
                        MF_STRING | if checked { MF_CHECKED } else { 0 }
                    },
                    id,
                    wide(text).as_ptr(),
                );
            }
        }
        let mut anchor = RECT::default();
        let chosen = unsafe {
            GetWindowRect(self.h(LIST_VIEW), &mut anchor);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.left,
                anchor.bottom,
                0,
                self.window,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            cmd
        };
        let mut next = self.view;
        match chosen {
            1 => next.sort = Sort::Name,
            2 => next.sort = Sort::Author,
            3 => next.sort = Sort::Added,
            4 => next.sort = Sort::ReleaseDate,
            5 => next.descending = !next.descending,
            6 => next.group = Group::None,
            7 => next.group = Group::Category,
            8 => next.group = Group::Source,
            9 => next.changed_first = !next.changed_first,
            10 => next.unlinked_last = !next.unlinked_last,
            11 => next.collapse_groups_on_startup = !next.collapse_groups_on_startup,
            _ => return,
        }
        if next != self.view {
            match next.write(&folder) {
                Ok(()) => {
                    self.view = next;
                    self.banner =
                        "List view saved on this PC. Tracked sources and links are unchanged."
                            .into();
                    self.refresh_list();
                }
                Err(error) => {
                    msg(self.window, &error, MB_OK | MB_ICONERROR);
                }
            }
        }
    }
    fn library(&mut self) {
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let mut anchor = RECT::default();
        unsafe {
            GetWindowRect(self.h(LIBRARY), &mut anchor);
            AppendMenuW(
                menu,
                MF_STRING | if self.path.is_none() { MF_GRAYED } else { 0 },
                1,
                wide("Import source list…").as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_STRING
                    | if self.tracked.is_empty() {
                        MF_GRAYED
                    } else {
                        0
                    },
                2,
                wide("Export source list…").as_ptr(),
            );
        }
        let selected = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.left,
                anchor.bottom,
                0,
                self.window,
                std::ptr::null(),
            )
        };
        unsafe {
            DestroyMenu(menu);
        }
        let result = match selected {
            1 if self.path.is_some() => {
                let Some(file) = file_dialog(self.window, false, false) else {
                    return;
                };
                translation::read(&file, &self.tracked).map(|plan| {
                    let notice = format!("Add {} supported source(s)?\r\n\r\n{} duplicate(s) and {} unsupported or malformed row(s) will stay in the original file. Existing sources won't be overwritten.\r\n\r\nLocal installed-app links are not restored. Credentials and unrecognized settings are not imported. {}{}",
                        plan.add.len(), plan.duplicates, plan.unsupported,
                        if plan.labels_adjusted == 0 { String::new() } else { format!("Some labels or categories could not be imported on {} source(s). ", plan.labels_adjusted) },
                        if plan.foreign { "Android installed versions are not treated as Windows versions." } else { "" });
                    if plan.add.is_empty() {
                        msg(self.window, &notice.replace("Add 0 supported source(s)?", "No new supported sources were found."), MB_OK | MB_ICONINFORMATION);
                    } else if msg(self.window, &notice, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES {
                        let count = plan.add.len();
                        let mut next = self.tracked.clone();
                        next.extend(plan.add);
                        if self.commit(next) {
                            self.selected = self.tracked.len().checked_sub(count);
                            self.banner = format!("Imported {count} source(s). Use Check all to fetch their releases.");
                            self.clear_filter();
                        }
                    }
                })
            }
            2 if !self.tracked.is_empty() => {
                let Some(file) = file_dialog(self.window, true, false) else {
                    return;
                };
                if self.path.as_ref().is_some_and(|p| {
                    std::fs::canonicalize(&file)
                        .ok()
                        .zip(std::fs::canonicalize(p).ok())
                        .is_some_and(|(a, b)| a == b)
                }) {
                    Err("Choose a backup destination outside the active app-list file.".into())
                } else {
                    translation::write(&file, &self.tracked).map(|()| {
                        self.banner =
                            "Source backup saved. Installed-app links stay on this PC.".into();
                        self.refresh_actions();
                    })
                }
            }
            _ => return,
        };
        if let Err(message) = result {
            msg(self.window, &message, MB_ICONERROR | MB_OK);
        }
    }
    fn options(&mut self) {
        let Some(i) = self.selected else { return };
        let item = &self.tracked[i];
        let release = self.release().map(|r| r.tag.clone());
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let mut anchor = RECT::default();
        unsafe {
            GetWindowRect(self.h(APP_OPTIONS), &mut anchor);
        }
        let tags_available = matches!(
            item.repo.forge(),
            obtainium_windows::Forge::GitHub
                | obtainium_windows::Forge::GitLab
                | obtainium_windows::Forge::Codeberg
                | obtainium_windows::Forge::SelfGitLab
                | obtainium_windows::Forge::Forgejo
        );
        let actions = [
            (
                1,
                if item.pinned {
                    "Unpin source"
                } else {
                    "Pin source"
                },
                true,
            ),
            (
                2,
                if item.track_only {
                    "Allow package reviews"
                } else {
                    "Track releases only"
                },
                true,
            ),
            (
                3,
                if item.exclude_from_background {
                    "Include in background checks"
                } else {
                    "Exclude from background checks"
                },
                true,
            ),
            (
                4,
                if item.skipped_tag.is_some() {
                    "Clear skipped release"
                } else {
                    "Skip this release"
                },
                item.skipped_tag.is_some() || release.is_some(),
            ),
            (
                5,
                if item.options.include_prereleases {
                    "Stable releases only"
                } else {
                    "Include prereleases"
                },
                matches!(
                    item.repo.forge(),
                    obtainium_windows::Forge::GitHub
                        | obtainium_windows::Forge::Codeberg
                        | obtainium_windows::Forge::Forgejo
                        | obtainium_windows::Forge::Gimp
                ),
            ),
            (
                6,
                match (item.repo.forge(), item.options.include_zip) {
                    (obtainium_windows::Forge::Vlc, true) => "Hide ZIP and 7z archives",
                    (obtainium_windows::Forge::Vlc, false) => "Show ZIP and 7z archives",
                    (_, true) => "Hide ZIP downloads",
                    (_, false) => "Show ZIP downloads",
                },
                !item.track_only,
            ),
            (
                7,
                if item.options.fallback_to_older_release {
                    "Check latest without fallback"
                } else {
                    "Allow fallback to older packages"
                },
                !item.track_only,
            ),
            (8, "Edit release-title or tag filter…", true),
            (
                9,
                "Edit package-name filter…",
                !item.track_only && !item.options.track_tags,
            ),
            (
                10,
                if item.options.track_tags {
                    "Track releases instead of tags"
                } else {
                    "Track repository tags"
                },
                tags_available,
            ),
            (11, "Link portable executable…", self.inventory.is_none()),
            (
                12,
                "Link MSI family by UpgradeCode…",
                self.inventory.is_none(),
            ),
            (13, "Link MSIX package family…", self.inventory.is_none()),
            (14, "Edit app categories…", true),
            (15, "Edit display name…", true),
            (16, "Edit author label…", true),
            (17, "Copy source URL", true),
        ];
        for (cmd, label, enabled) in actions {
            unsafe {
                AppendMenuW(
                    menu,
                    MF_STRING | if enabled { 0 } else { MF_GRAYED },
                    cmd,
                    wide(label).as_ptr(),
                );
            }
        }
        let chosen = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.left,
                anchor.top,
                0,
                self.window,
                std::ptr::null(),
            )
        };
        unsafe {
            DestroyMenu(menu);
        }
        if chosen == 17 {
            let selected_repo = selected(self.h(APPS))
                .and_then(|row| self.app_rows.get(row))
                .and_then(Row::app_index)
                .and_then(|i| self.tracked.get(i))
                .map(|app| &app.repo);
            if selected_repo == Some(&item.repo) {
                self.copy_source_urls();
            } else {
                self.banner = "Nothing copied. The selected source changed.".into();
                self.refresh_actions();
            }
            return;
        }
        let mut rows = self.tracked.clone();
        match chosen {
            1 => rows[i].pinned = !rows[i].pinned,
            2 => rows[i].track_only = !rows[i].track_only,
            3 => rows[i].exclude_from_background = !rows[i].exclude_from_background,
            4 => {
                rows[i].skipped_tag = if rows[i].skipped_tag.is_some() {
                    None
                } else {
                    release
                }
            }
            5 => rows[i].options.include_prereleases = !rows[i].options.include_prereleases,
            6 => rows[i].options.include_zip = !rows[i].options.include_zip,
            7 => {
                rows[i].options.fallback_to_older_release =
                    !rows[i].options.fallback_to_older_release
            }
            8 | 9 => {
                let release = chosen == 8;
                self.editing_rule = Some(if release {
                    EditingRule::Release
                } else {
                    EditingRule::Package
                });
                let input = self.h(INPUT);
                set_text(
                    input,
                    if release {
                        &rows[i].options.release_filter
                    } else {
                        &rows[i].options.package_filter
                    },
                );
                self.refresh_actions();
                unsafe {
                    SetFocus(input);
                }
                send(input, EM_SETSEL, 0, -1);
                return;
            }
            10 => rows[i].options.track_tags = !rows[i].options.track_tags,
            11 => {
                self.start_portable();
                return;
            }
            12 | 13 => {
                self.editing_rule = Some(if chosen == 12 {
                    EditingRule::MsiFamily
                } else {
                    EditingRule::MsixFamily
                });
                let input = self.h(INPUT);
                set_text(input, "");
                self.refresh_actions();
                unsafe {
                    SetFocus(input);
                }
                return;
            }
            14..=16 => {
                let (mode, text) = match chosen {
                    14 => (
                        EditingRule::Categories,
                        format_categories(&rows[i].labels.categories),
                    ),
                    15 => (EditingRule::DisplayName, rows[i].labels.name.clone()),
                    _ => (EditingRule::AuthorLabel, rows[i].labels.author.clone()),
                };
                self.editing_rule = Some(mode);
                let input = self.h(INPUT);
                if chosen == 14 {
                    send(input, EM_SETLIMITTEXT, 2048, 0);
                }
                set_text(input, &text);
                self.refresh_actions();
                unsafe {
                    SetFocus(input);
                }
                send(input, EM_SETSEL, 0, -1);
                return;
            }
            _ => return,
        }
        if self.commit(rows) {
            self.banner = "Source options saved.".into();
            if chosen >= 5 {
                self.releases.remove(&self.tracked[i].repo.key());
            }
            self.refresh_list();
            if chosen >= 5 {
                self.start(vec![self.tracked[i].clone()]);
            }
        }
    }
    fn finish_rule(&mut self) {
        let (Some(index), Some(mode)) = (self.selected, self.editing_rule) else {
            return;
        };
        let mut rows = self.tracked.clone();
        let text = control_text(self.h(INPUT));
        match mode {
            EditingRule::Categories | EditingRule::DisplayName | EditingRule::AuthorLabel => {
                let labels = &mut rows[index].labels;
                let value = text.trim();
                let status = match mode {
                    EditingRule::Categories => {
                        parse_categories(value).map(|categories| labels.categories = categories)
                    }
                    _ if !valid_name(value) => {
                        Err("Use up to 100 characters without hidden control characters.")
                    }
                    EditingRule::DisplayName => {
                        labels.name = value.into();
                        Ok(())
                    }
                    _ => {
                        labels.author = value.into();
                        Ok(())
                    }
                };
                if let Err(error) = status {
                    msg(self.window, error, MB_OK | MB_ICONWARNING);
                } else if self.commit(rows) {
                    self.cancel_rule();
                    self.banner =
                        "App labels saved. The source and installed-app link are unchanged.".into();
                    self.refresh_list();
                }
                return;
            }
            EditingRule::Release => {
                // A cleared rule must not leave a hidden inversion behind.
                if text.is_empty() {
                    rows[index].options.invert_release_filter = false;
                }
                rows[index].options.release_filter = text;
            }
            EditingRule::Package => rows[index].options.package_filter = text,
            EditingRule::MsiFamily => {
                let Some(code) = msi_upgrade_code(&text) else {
                    msg(
                        self.window,
                        "Enter the publisher's MSI UpgradeCode GUID, not a ProductCode.",
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                };
                self.cancel_rule();
                self.start_installed_lookup(
                    "Looking up this MSI family in Windows…",
                    move || platform::msi_family(&code),
                );
                return;
            }
            EditingRule::MsixFamily => {
                let Some(family) = msix_family_name(&text) else {
                    msg(
                        self.window,
                        "Enter the exact MSIX package family name, including the publisher ID.",
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                };
                self.cancel_rule();
                self.start_installed_lookup(
                    "Looking up this MSIX package family in Windows…",
                    move || platform::msix_family(&family),
                );
                return;
            }
        }
        if let Err(problem) = rows[index].options.validate() {
            msg(self.window, &problem, MB_OK | MB_ICONWARNING);
            return;
        }
        if self.commit(rows) {
            self.cancel_rule();
            self.releases.remove(&self.tracked[index].repo.key());
            self.refresh_list();
            self.start(vec![self.tracked[index].clone()]);
        }
    }
    fn cancel_rule(&mut self) {
        if self.editing_rule.take().is_some() {
            send(self.h(INPUT), EM_SETLIMITTEXT, 1024, 0);
            set_text(self.h(INPUT), "");
            self.refresh_actions();
        }
    }
    fn start_portable(&mut self) {
        if self.path.is_none() || self.installed_lookup.is_some() || self.inventory.is_some() {
            return;
        }
        let Some(file) = file_dialog(self.window, false, true) else {
            return;
        };
        self.start_installed_lookup(
            "Reading the selected file's Windows version information…",
            move || platform::portable_app(&file),
        );
    }
    fn start_installed_lookup(
        &mut self,
        status: &str,
        lookup: impl FnOnce() -> Result<InstalledApp, String> + Send + 'static,
    ) {
        if self.path.is_none() || self.installed_lookup.is_some() || self.inventory.is_some() {
            return;
        }
        let Some(repo) = self.current().map(|app| app.repo.clone()) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let target = self.window as usize;
        if std::thread::Builder::new()
            .name("installed-version-lookup".into())
            .spawn(move || {
                let _ = tx.send((repo, lookup()));
                unsafe {
                    PostMessageW(target as HWND, WORK_READY, 0, 0);
                }
            })
            .is_ok()
        {
            self.installed_lookup = Some(rx);
            self.banner = status.into();
            self.refresh_actions();
        }
    }
    fn finish_installed_lookup(&mut self, repo: Repo, result: Result<InstalledApp, String>) {
        let Some(index) = self.selected.filter(|i| self.tracked[*i].repo == repo) else {
            self.banner = "Source selection changed. No installed link was saved.".into();
            return;
        };
        self.banner = "No installed link was changed.".into();
        let entry = match result {
            Ok(entry) => entry,
            Err(error) => {
                msg(self.window, &error, MB_OK | MB_ICONWARNING);
                return;
            }
        };
        let portable = entry.identity.id.strip_prefix(platform::PORTABLE_PREFIX);
        let is_portable = portable.is_some();
        let msix = entry.identity.id.strip_prefix(MSIX_FAMILY_PREFIX);
        let is_msix = msix.is_some();
        let prompt = if let Some(path) = portable {
            format!(
                "Link this exact file to {}?\r\n\r\nFile: {path}\r\nFile version: {}\r\n\r\nObtainium will read the version at this path. It will not run the file, verify the file's publisher, or assume that its file version equals a release tag. Any previous installed-app link for this source will be replaced.",
                repo.key(),
                entry.version
            )
        } else if let Some(family) = msix {
            format!(
                "Link this MSIX package family to {}?\r\n\r\nFamily: {family}\r\nInstalled version: {}\r\nScope: current Windows user\r\n\r\nThis reads registration metadata only. Nothing will run or install. Any previous link for this source will be replaced.",
                repo.key(),
                entry.version
            )
        } else {
            let family = entry
                .identity
                .id
                .strip_prefix(MSI_FAMILY_PREFIX)
                .unwrap_or_default();
            format!(
                "Link this exact Windows Installer family to {}?\r\n\r\nFamily and scope: {family}\r\nName: {}\r\nRegistered publisher: {}\r\nInstalled version: {}\r\n\r\nNothing will run or install. An ambiguous family, different context or changed publisher will not be treated as the same installation. Any previous link for this source will be replaced.",
                repo.key(),
                entry.identity.name,
                entry.identity.publisher,
                entry.version
            )
        };
        if msg(
            self.window,
            &prompt,
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return;
        }
        let mut rows = self.tracked.clone();
        rows[index].installed = Some(entry.identity.clone());
        if self.commit(rows) {
            self.installed
                .retain(|app| !app.identity.id.eq_ignore_ascii_case(&entry.identity.id));
            self.installed.push(entry);
            self.choosing_installed = false;
            self.banner = if is_portable {
                "Portable file linked. Nothing was run."
            } else if is_msix {
                "Installed MSIX family linked. Nothing was run."
            } else {
                "Installed MSI family linked. Nothing was run."
            }
            .into();
        }
    }
    fn bind_installed(&mut self) {
        let Some(i) = self.selected else { return };
        let Some(entry) = selected(self.h(ASSETS)).and_then(|n| self.registry_entries().nth(n))
        else {
            return;
        };
        let mut rows = self.tracked.clone();
        let publisher = &entry.identity.publisher;
        let label = format!(
            "Link {} to this exact Windows entry?\r\n\r\n{}\r\nPublisher: {}\r\nInstalled version: {}\r\nWindows entry: {}\r\n\r\nIf an update replaces this entry, link the new one again.",
            rows[i].repo.key(),
            entry.identity.name,
            if publisher.is_empty() {
                "not reported"
            } else {
                publisher
            },
            entry.version,
            entry.identity.id
        );
        if msg(
            self.window,
            &label,
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
        ) != IDYES
        {
            return;
        }
        rows[i].installed = Some(entry.identity.clone());
        if self.commit(rows) {
            self.choosing_installed = false;
            self.banner = "Installed Windows app linked.".into();
            self.refresh_detail();
        }
    }
    #[cfg(all(test, feature = "qa-fixtures"))]
    fn apply_age_fixture_preview(
        &mut self,
        preview: age_preferences::Preview,
        approved: bool,
    ) -> Result<bool, String> {
        if !self.fixture_no_io
            || self.pending.is_some()
            || self.install.is_some()
            || self.background_worker.is_some()
            || !self
                .path
                .as_deref()
                .and_then(Path::parent)
                .is_some_and(|folder| preview.is_for_folder(folder))
        {
            return Err("Finish the current work before applying this preview.".into());
        }
        match preview.apply(&self.tracked, approved) {
            Ok(age_preferences::Apply::Canceled | age_preferences::Apply::Unchanged) => Ok(false),
            Ok(age_preferences::Apply::Updated(next)) => {
                self.age_preferences = Some(next);
                self.age_profile_blocked = false;
                self.releases.clear();
                self.background_report = None;
                self.showing_notes = false;
                self.banner =
                    "Minimum update age saved locally. Check again for fresh release details."
                        .into();
                self.refresh_list();
                Ok(true)
            }
            Err(error) => {
                // The preview can no longer attest to the on-disk policy.
                // Don't let an old review survive a failed apply attempt.
                self.age_profile_blocked = true;
                self.releases.clear();
                self.background_report = None;
                self.showing_notes = false;
                self.banner =
                    format!("{error} Package actions are off until the preferences are verified.");
                self.refresh_list();
                Err(error)
            }
        }
    }

    fn review_is_selected(&self, review: &Review) -> bool {
        self.pending.is_none()
            && !self.showing_notes
            && self.package_rows_ok.get()
            && self
                .current()
                .is_some_and(|app| app.repo.key() == review.key())
            && selected(self.h(ASSETS)) == Some(review.position())
            && unsafe { IsWindow(self.window) } != 0
            && self.current_review_asset(review).is_some()
    }
    fn review_can_install(&self, review: &Review) -> bool {
        self.current_review_asset(review).is_some_and(|asset| {
            self.tracked
                .iter()
                .find(|app| app.repo.key() == review.key())
                .is_some_and(|app| {
                    matches!(
                        package_action(app.repo.forge(), asset, &self.device),
                        PackageAction::Install(_)
                    )
                })
        }) && unsafe { IsWindow(self.window) } != 0
    }
    fn download(&mut self) {
        if self.showing_notes
            || self.pending.is_some()
            || self.editing_rule.is_some()
            || !self.package_rows_ok.get()
            || self.install.is_some()
            || self.background_worker.is_some()
            || self.current().is_none_or(|a| a.track_only)
            || self.release().is_none_or(|r| r.license.is_none())
        {
            return;
        }
        let Some(position) = selected(self.h(ASSETS)) else {
            return;
        };
        let Some(asset) = self.release().and_then(|r| r.assets.get(position)).cloned() else {
            return;
        };
        let Some(app) = self.current() else {
            return;
        };
        let source = app.repo.key();
        let Some(review) = self
            .releases
            .get(&source)
            .and_then(|reply| reply.start_review(app, position, asset.clone()))
        else {
            return;
        };
        let forge = app.repo.forge();
        let destination = asset.url.host_str().unwrap_or("unknown host");
        match package_action(forge, &asset, &self.device) {
            PackageAction::Install(fit) => {
                let Some(root) = self
                    .path
                    .as_deref()
                    .and_then(|p| p.parent())
                    .map(PathBuf::from)
                else {
                    msg(
                        self.window,
                        "The local installer staging folder is unavailable.",
                        MB_OK | MB_ICONWARNING,
                    );
                    return;
                };
                let prompt = format!(
                    "Download and open this installer with Windows?\r\n\r\nSource: {source}\r\nDownload host: {destination}\r\n{}\r\nCompatibility: {}\r\n\r\nThe file will be checked against the source’s SHA-256 and size. Verify the publisher in the installer. Windows controls its prompts and security checks. No silent install.",
                    asset.description(),
                    fit.label()
                );
                if msg(
                    self.window,
                    &prompt,
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) != IDYES
                {
                    return;
                }
                if !self.review_is_selected(&review) || !self.review_can_install(&review) {
                    self.banner = "Package selection changed; nothing was downloaded.".into();
                    self.refresh_actions();
                    return;
                }
                #[cfg(all(test, feature = "qa-fixtures"))]
                if self.fixture_no_io {
                    self.banner = "Offline fixture: package was not downloaded.".into();
                    self.refresh_actions();
                    return;
                }
                let (tx, rx) = mpsc::channel();
                let target = self.window as usize;
                let device = self.device.clone();
                let worker = std::thread::Builder::new()
                    .name("installer-download".into())
                    .spawn(move || {
                        // Whether the receiver disconnected before send or
                        // dropped a queued result, Staged owns its cleanup.
                        if tx
                            .send((review, platform::stage(&root, forge, &asset, &device)))
                            .is_ok()
                        {
                            unsafe {
                                PostMessageW(target as HWND, WORK_READY, 0, 0);
                            }
                        }
                    });
                if worker.is_ok() {
                    self.install = Some(rx);
                    self.banner = "Downloading and checking the package…".into();
                } else {
                    self.banner = "Could not start the download; nothing was opened.".into();
                }
                self.refresh_actions();
            }
            PackageAction::Incompatible => {
                msg(
                    self.window,
                    "This package's platform or architecture label does not match this PC. Nothing will download or open. You can still visit the publisher using Release page.",
                    MB_OK | MB_ICONWARNING,
                );
            }
            PackageAction::ReviewPublisher(_) => {
                let Some(publisher) = app.repo.forge().publisher_review() else {
                    return;
                };
                let url = app.repo.release_index();
                if msg(
                    self.window,
                    &format!(
                        "Open {publisher}'s official page for manual review? The package label does not prove compatibility. No installer will download or open from Obtainium."
                    ),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) == IDYES
                    && self.review_is_selected(&review)
                {
                    self.open(&url);
                }
            }
            PackageAction::ReviewFile(_) => {
                let prompt = format!(
                    "Open the publisher’s download in your browser?\r\n\r\nSource: {source}\r\nDownload host: {destination}\r\n{}\r\n\r\nObtainium could not verify this selection for in-app installation. Check compatibility and the publisher before running anything.",
                    asset.description()
                );
                if msg(
                    self.window,
                    &prompt,
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) == IDYES
                    && self.review_is_selected(&review)
                {
                    self.open(asset.url.as_str());
                }
            }
        }
    }
    fn open(&self, url: &str) {
        #[cfg(all(test, feature = "qa-fixtures"))]
        if self.fixture_no_io {
            return;
        }
        let code = unsafe {
            ShellExecuteW(
                self.window,
                wide("open").as_ptr(),
                wide(url).as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if code <= 32 {
            msg(
                self.window,
                "Windows could not open your browser.",
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        for font in self.fonts.drain(..) {
            unsafe {
                DeleteObject(font);
            }
        }
    }
}

unsafe extern "system" fn procedure(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_CREATE => {
            let ui = Ui::new(window);
            if ui.controls.iter().any(|h| h.is_null()) {
                return -1;
            }
            ui.layout();
            APP.with(|app| *app.borrow_mut() = Some(ui));
            0
        }
        WM_GETMINMAXINFO => {
            let limits = unsafe { &mut *(lp as *mut MINMAXINFO) };
            let dpi = unsafe { GetDpiForWindow(window) }.max(96) as i32;
            limits.ptMinTrackSize.x = 790 * dpi / 96;
            limits.ptMinTrackSize.y = 622 * dpi / 96;
            0
        }
        WM_DPICHANGED => {
            let rect = unsafe { &*(lp as *const RECT) };
            unsafe {
                SetWindowPos(
                    window,
                    null_mut(),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            with_ui(|ui| {
                ui.apply_fonts();
                ui.layout();
            });
            0
        }
        WM_SIZE => {
            with_ui(|ui| ui.layout());
            0
        }
        WORK_READY => {
            if !with_ui(|ui| ui.poll()) {
                // A Windows modal prompt can pump messages while an outer
                // UI command still owns the state. Repost after it returns.
                DEFERRED_WORK.with(|pending| pending.set(true));
            }
            0
        }
        WM_COMMAND => {
            with_ui(|ui| ui.command(wp as u16, (wp >> 16) as u16));
            0
        }
        WM_CTLCOLORSTATIC => {
            let brush = unsafe { DefWindowProcW(window, message, wp, lp) };
            let dc = wp as HDC;
            let control = lp as HWND;
            with_ui(|ui| {
                if control == ui.controls[0]
                    && !high_contrast()
                    && unsafe { GetSysColor(COLOR_WINDOWTEXT) } < 0x404040
                {
                    unsafe {
                        SetTextColor(dc, 0x00B53864);
                    }
                }
            });
            brush
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(window, message, wp, lp) },
    }
}

fn with_ui(f: impl FnOnce(&mut Ui)) -> bool {
    APP.with(|slot| {
        let Ok(mut state) = slot.try_borrow_mut() else {
            return false;
        };
        let Some(ui) = state.as_mut() else {
            return false;
        };
        f(ui);
        let window = ui.window;
        drop(state);
        if DEFERRED_WORK.with(|pending| pending.replace(false)) {
            unsafe {
                PostMessageW(window, WORK_READY, 0, 0);
            }
        }
        true
    })
}

fn high_contrast() -> bool {
    let size = std::mem::size_of::<HIGHCONTRASTW>() as u32;
    let mut state = HIGHCONTRASTW {
        cbSize: size,
        ..Default::default()
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size,
            (&mut state as *mut HIGHCONTRASTW).cast(),
            0,
        ) != 0
    };
    ok && state.dwFlags & HCF_HIGHCONTRASTON != 0
}

pub fn run(startup_review: Option<Result<source_link::Preview, source_link::Error>>) {
    unsafe {
        let mutex = CreateMutexW(
            std::ptr::null(),
            0,
            wide("Local\\ObtainiumWindowsAppList").as_ptr(),
        );
        let duplicate = GetLastError() == ERROR_ALREADY_EXISTS;
        if mutex.is_null() || duplicate {
            msg(
                null_mut(),
                if duplicate {
                    "Obtainium for Windows is already running in this session."
                } else {
                    "Could not start Obtainium for Windows."
                },
                MB_OK | MB_ICONWARNING,
            );
            if !mutex.is_null() {
                CloseHandle(mutex);
            }
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = wide("ObtainiumWindowsMain");
        let instance = GetModuleHandleW(std::ptr::null());
        let icon = LoadIconW(instance, std::ptr::without_provenance::<u16>(1));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: icon,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let dpi = GetDpiForSystem().max(96) as i32;
        let window = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class.as_ptr(),
            wide(TITLE).as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980 * dpi / 96,
            690 * dpi / 96,
            null_mut(),
            null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            msg(
                null_mut(),
                "Could not create the main window.",
                MB_OK | MB_ICONERROR,
            );
            CloseHandle(mutex);
            return;
        }
        ShowWindow(window, SW_SHOW);
        UpdateWindow(window);
        SetFocus(GetDlgItem(window, i32::from(INPUT)));
        with_ui(|ui| ui.after_start(startup_review));
        let mut event = MSG::default();
        while GetMessageW(&mut event, null_mut(), 0, 0) > 0 {
            let filter = GetDlgItem(window, i32::from(FILTER_APPS));
            if event.message == WM_KEYDOWN
                && event.wParam == usize::from(b'F')
                && GetKeyState(VK_CONTROL as i32) < 0
                && IsWindowEnabled(filter) != 0
            {
                SetFocus(filter);
                send(filter, EM_SETSEL, 0, -1);
            } else if event.message == WM_KEYDOWN
                && event.wParam == VK_ESCAPE as usize
                && GetFocus() == filter
            {
                with_ui(|ui| ui.clear_filter());
            } else if event.message == WM_KEYDOWN
                && GetFocus() == GetDlgItem(window, i32::from(APPS))
                && [VK_SPACE as usize, VK_RETURN as usize].contains(&event.wParam)
                && APP.with(|app| {
                    app.borrow().as_ref().is_some_and(|ui| {
                        selected(ui.h(APPS))
                            .and_then(|i| ui.app_rows.get(i))
                            .and_then(Row::header_key)
                            .is_some()
                    })
                })
            {
                if event.lParam as usize & (1 << 30) == 0 {
                    with_ui(|ui| {
                        ui.toggle_group_row();
                    });
                }
            } else if event.message == WM_KEYDOWN
                && GetFocus() == GetDlgItem(window, i32::from(APPS))
                && [VK_SPACE as usize, VK_ESCAPE as usize].contains(&event.wParam)
                && APP.with(|app| app.borrow().as_ref().is_some_and(|ui| ui.marks.is_some()))
            {
                with_ui(|ui| {
                    if ui.marks.is_some() && event.lParam as usize & (1 << 30) == 0 {
                        if event.wParam == VK_SPACE as usize {
                            ui.toggle_marked_row();
                        } else {
                            ui.toggle_multi();
                        }
                    }
                });
            } else if event.message == WM_KEYDOWN
                && event.wParam == VK_RETURN as usize
                && GetFocus() == GetDlgItem(window, i32::from(INPUT))
            {
                with_ui(|ui| ui.command(ADD, BN_CLICKED as u16));
            } else if event.message == WM_KEYDOWN
                && event.wParam == VK_ESCAPE as usize
                && GetFocus() == GetDlgItem(window, i32::from(INPUT))
            {
                with_ui(|ui| ui.cancel_rule());
            } else if IsDialogMessageW(window, &event) == 0 {
                TranslateMessage(&event);
                DispatchMessageW(&event);
            }
        }
        APP.with(|app| *app.borrow_mut() = None);
        CloseHandle(mutex);
    }
}

#[cfg(test)]
mod list_tests {
    use super::insert_app_rows;

    #[test]
    fn a_bad_native_insert_cannot_leave_a_shifted_source_map() {
        for native_result in [-1, -2, 0, 4] {
            let mut accepted = Vec::new();
            assert!(!insert_app_rows(&[0, 1, 2, 3], |index| {
                accepted.push(*index);
                if *index == 1 { native_result } else { *index }
            }));
            assert_eq!(accepted, [0, 1]);
        }
        assert!(insert_app_rows(&[0, 1, 2, 3], |index| *index));
    }
}

mod discovery_ui;

#[cfg(all(test, feature = "qa-fixtures"))]
mod source_link_fixture;

#[cfg(all(test, feature = "qa-fixtures"))]
mod config_preview_fixture;

mod share_ui;

#[cfg(all(test, feature = "qa-fixtures"))]
mod package_gui_fixture {
    use super::*;
    use obtainium_windows::{compat::Architecture, source_policy::checked_github_fixture};
    use serde_json::json;

    fn fixture_app() -> Tracked {
        serde_json::from_value(
            json!({"repo": Repo::parse("qa/local-package-fixture").unwrap(), "recorded_tag":"v1"}),
        )
        .unwrap()
    }

    fn fixture_metadata(tag: &str, published_at: Option<&str>) -> Vec<u8> {
        let assets = ["authored-setup-arm64.exe", "authored-setup-x64.exe"].map(|name| json!({
            "name": name, "browser_download_url": format!("https://github.com/qa/local-package-fixture/releases/download/{tag}/{name}"),
            "size": 2_097_152, "state": "uploaded", "digest": format!("sha256:{}", "ab".repeat(32))
        }));
        serde_json::to_vec(&json!({"tag_name":tag, "published_at":published_at,"draft":false,"prerelease":false,"assets":assets})).unwrap()
    }

    fn fixture_license(tag: &str) -> Vec<u8> {
        serde_json::to_vec(&json!({"path":"LICENSE", "html_url":format!("https://github.com/qa/local-package-fixture/blob/refs/tags/{tag}/LICENSE"), "license":{"spdx_id":"MIT"}})).unwrap()
    }

    fn reply(app: &Tracked, tag: &str, licence: bool) -> Reply<ForegroundRelease> {
        let metadata = fixture_metadata(tag, Some("2026-05-01T12:00:00Z"));
        let licence = if licence {
            fixture_license(tag)
        } else {
            b"{}".to_vec()
        };
        Reply::new(
            SourceScope::new(app),
            checked_github_fixture(&app.repo, &metadata, &licence).map(ForegroundRelease::ordinary),
        )
    }

    fn row(list: HWND, position: usize) -> String {
        let length = send(list, LB_GETTEXTLEN, position, 0);
        assert!(length > 0);
        let mut text = vec![0u16; length as usize + 1];
        assert_eq!(
            send(list, LB_GETTEXT, position, text.as_mut_ptr() as LPARAM),
            length
        );
        String::from_utf16(&text[..length as usize]).unwrap()
    }

    #[test]
    fn exact_rendered_package_and_review_are_invalidated_without_io() {
        let profile = std::env::temp_dir().join(format!("obtainium-gui-qa-{}", crate::run_id()));
        std::fs::create_dir(&profile).unwrap();
        let apps_path = profile.join("apps.json");
        let app = fixture_app();
        save(&apps_path, std::slice::from_ref(&app)).unwrap();
        let original = std::fs::read(&apps_path).unwrap();
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Obtainium package QA fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                80,
                80,
                1020,
                690,
                null_mut(),
                null_mut(),
                instance,
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        let mut ui = Ui::open_profile(window, Some(apps_path.clone()));
        assert!(ui.controls.iter().all(|control| !control.is_null()));
        ui.fixture_no_io = true;
        ui.device = Device {
            host: Some(Architecture::X64),
            process: Some(Architecture::X64),
            ..Device::default()
        };
        let key = app.repo.key();
        ui.releases.insert(key.clone(), reply(&app, "v2", true));
        ui.layout();
        ui.refresh_list();
        let packages = ui.h(ASSETS);
        unsafe {
            ShowWindow(window, SW_SHOW);
            UpdateWindow(window);
        }
        assert_eq!(send(packages, LB_GETCOUNT, 0, 0), 2);
        assert!(row(packages, 0).contains("authored-setup-arm64.exe"));
        assert!(row(packages, 1).contains("Recommended: authored-setup-x64.exe"));
        assert_eq!(selected(packages), Some(1));
        assert_eq!(control_text(ui.h(DOWNLOAD)), "Review installation…");
        let review = ui.releases[&key]
            .start_review(&app, 1, ui.release().unwrap().assets[1].clone())
            .unwrap();
        assert!(ui.review_is_selected(&review));
        assert!(ui.review_can_install(&review));
        if std::env::var_os("OBTAINIUM_QA_SHOW_REVIEW").is_some() {
            ui.download();
            assert!(ui.install.is_none());
        }
        send(packages, LB_SETCURSEL, 0, 0);
        ui.refresh_actions();
        assert!(!ui.review_is_selected(&review));
        assert_eq!(control_text(ui.h(DOWNLOAD)), "Show compatibility warning…");
        ui.releases.insert(key.clone(), reply(&app, "v3", true));
        ui.refresh_detail();
        assert_eq!(selected(packages), Some(1));
        assert!(!ui.review_can_install(&review));
        ui.tracked[0].options.package_filter = "abc".into();
        ui.refresh_detail();
        assert_eq!(send(packages, LB_GETCOUNT, 0, 0), 0);
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        ui.releases.insert(key, reply(&ui.tracked[0], "v3", false));
        ui.refresh_detail();
        assert_eq!(send(packages, LB_GETCOUNT, 0, 0), 0);
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        assert_eq!(std::fs::read(&apps_path).unwrap(), original);
        unsafe {
            DestroyWindow(window);
        }
        drop(ui);
        std::fs::remove_dir_all(profile).unwrap();
    }

    struct Scenario<'a> {
        tag: &'a str,
        published: Option<&'a str>,
        fallback: bool,
        license_matches: bool,
        now: SystemTime,
    }

    fn inject_age_reply(ui: &mut Ui, case: Scenario<'_>) {
        use obtainium_windows::source_policy::{GitHubMetadata, github_checked_with_input};
        let app = &ui.tracked[0];
        let policy = Arc::clone(ui.age_preferences.as_ref().unwrap());
        let outcome = github_checked_with_input(app, &policy, case.now, |kind| match kind {
            GitHubMetadata::LatestRelease => Ok(fixture_metadata(case.tag, case.published)),
            GitHubMetadata::ExactTagLicense(_) => Ok(fixture_license(if case.license_matches {
                case.tag
            } else {
                "other"
            })),
            GitHubMetadata::FirstReleasePage => {
                if case.fallback {
                    let old: serde_json::Value = serde_json::from_slice(&fixture_metadata(
                        "v1",
                        Some("1999-12-31T23:00:00Z"),
                    ))
                    .unwrap();
                    Ok(serde_json::to_vec(&[old]).unwrap())
                } else {
                    Ok(b"[]".to_vec())
                }
            }
        })
        .unwrap();
        let result = ForegroundRelease::from_age(app, policy, case.now, outcome);
        let reply = Reply::new(SourceScope::new(app), result);
        let (tx, rx) = mpsc::channel();
        tx.send((app.repo.key(), reply)).unwrap();
        drop(tx);
        ui.total = 1;
        ui.completed = 0;
        ui.discarded = 0;
        ui.pending = Some(rx);
        ui.poll();
        assert_eq!(ui.discarded, 0);
    }

    #[test]
    fn age_foreground_worker_reply_renders_holds_and_clears_all_package_actions() {
        let profile =
            std::env::temp_dir().join(format!("obtainium-age-gui-qa-{}", crate::run_id()));
        std::fs::create_dir(&profile).unwrap();
        let apps_path = profile.join("apps.json");
        let app = fixture_app();
        save(&apps_path, std::slice::from_ref(&app)).unwrap();
        let original = std::fs::read(&apps_path).unwrap();
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Obtainium age QA fixture").as_ptr(),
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
        let mut ui = Ui::open_profile(window, Some(apps_path.clone()));
        ui.fixture_no_io = true;
        ui.device = Device {
            host: Some(Architecture::X64),
            process: Some(Architecture::X64),
            ..Device::default()
        };
        let mut prefs = age_preferences::Preferences::default();
        prefs.set_default(1).unwrap();
        ui.age_preferences = Some(Arc::new(prefs.clone()));
        ui.layout();
        let packages = ui.h(ASSETS);
        let now = SystemTime::now();
        let held = |ui: &Ui, status: &str| {
            assert_eq!(send(ui.h(ASSETS), LB_GETCOUNT, 0, 0), 0);
            assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
            assert_eq!(unsafe { IsWindowEnabled(ui.h(RECORD)) }, 0);
            assert!(
                control_text(ui.controls[12]).contains(status),
                "{}",
                control_text(ui.controls[12])
            );
        };
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v2",
                published: Some("2020-05-01T10:00:00Z"),
                fallback: false,
                license_matches: true,
                now,
            },
        );
        assert_eq!(send(packages, LB_GETCOUNT, 0, 0), 2);
        let review = ui.releases[&app.repo.key()]
            .start_review(&app, 1, ui.release().unwrap().assets[1].clone())
            .unwrap();
        assert!(ui.review_can_install(&review));
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v3",
                published: Some("2070-10-01T18:00:00Z"),
                fallback: false,
                license_matches: true,
                now,
            },
        );
        held(&ui, "has not reached the minimum age");
        assert!(!ui.review_can_install(&review));
        if std::env::var_os("OBTAINIUM_QA_SHOW_AGE").is_some() {
            unsafe {
                ShowWindow(window, SW_SHOW);
                RedrawWindow(
                    window,
                    std::ptr::null(),
                    null_mut(),
                    RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v3",
                published: Some("2070-10-01T18:00:00Z"),
                fallback: true,
                license_matches: true,
                now,
            },
        );
        held(&ui, "historical alternative is not an update suggestion");
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v4",
                published: None,
                fallback: false,
                license_matches: false,
                now,
            },
        );
        held(&ui, "License evidence was not verified");
        ui.tracked[0].options.track_tags = true;
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v4",
                published: None,
                fallback: false,
                license_matches: false,
                now,
            },
        );
        held(&ui, "does not yet support the configured minimum age");
        ui.tracked[0].options.track_tags = false;
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v2",
                published: Some("2020-05-01T10:00:00Z"),
                fallback: false,
                license_matches: true,
                now,
            },
        );
        assert_eq!(send(packages, LB_GETCOUNT, 0, 0), 2);
        ui.age_preferences = Some(Arc::new(prefs));
        ui.refresh_detail();
        held(&ui, "check is no longer current");
        inject_age_reply(
            &mut ui,
            Scenario {
                tag: "v2",
                published: Some("2020-05-01T10:00:00Z"),
                fallback: false,
                license_matches: true,
                now: now + std::time::Duration::from_secs(600),
            },
        );
        held(&ui, "check is no longer current");
        assert_eq!(std::fs::read(&apps_path).unwrap(), original);
        unsafe {
            DestroyWindow(window);
        }
        drop(ui);
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn age_foreground_routed_worker_uses_mock_transport_and_exact_reply_boundary() {
        use obtainium_windows::{
            github_metadata::Response,
            github_window::{Authority, CheckError, Clock, Hold, durable::DurableWindow},
            source_policy::AgeChecked,
        };
        use std::{
            io::Cursor,
            sync::Mutex,
            time::{Duration, Instant, UNIX_EPOCH},
        };
        use ureq::http::{HeaderMap, HeaderValue};

        let root =
            std::env::temp_dir().join(format!("obtainium-routed-age-gui-{}", crate::run_id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("apps.json");
        let mut eligible = fixture_app();
        // This user-selected check can include a background-excluded source.
        eligible.exclude_from_background = true;
        let mut off = eligible.clone();
        off.repo = Repo::parse("qa/local-zero-override").unwrap();
        let mut unsupported = eligible.clone();
        unsupported.repo = Repo::parse("https://codeberg.org/qa/local-age-unsupported").unwrap();
        let apps = [eligible.clone(), off.clone(), unsupported.clone()];
        save(&path, &apps).unwrap();
        let tracked_bytes = std::fs::read(&path).unwrap();
        let mut profile = age_preferences::Profile::read(&root).unwrap();
        profile.preferences.set_default(7).unwrap();
        profile
            .preferences
            .set_override(&off.repo, Some(0))
            .unwrap();
        profile.save().unwrap();
        let policy = Arc::new(profile.preferences);
        let age_path = root.join("release-age.json");
        let age_bytes = std::fs::read(&age_path).unwrap();
        let calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Obtainium routed age QA fixture").as_ptr(),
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
        ui.age_preferences = Some(Arc::clone(&policy));
        ui.device = Device {
            host: Some(Architecture::X64),
            process: Some(Architecture::X64),
            ..Device::default()
        };
        ui.layout();
        ui.refresh_list();
        let launch = |ui: &mut Ui, rows: Vec<Tracked>, rate_limit: bool| {
            let root = root.clone();
            let path = path.clone();
            let age_path = age_path.clone();
            let age_bytes = age_bytes.clone();
            let policy = Arc::clone(&policy);
            let calls = Arc::clone(&calls);
            ui.start_worker(rows, move |rows, emit| {
                let origin = Instant::now();
                let clock = || Clock { unix_seconds: SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs(), elapsed: origin.elapsed() };
                let outcomes = DurableWindow::read(&root, clock()).and_then(|mut window| {
                    window.run(true, |batch| rows.iter().map(|app| {
                        let observed_at = SystemTime::now();
                        let outcome = match policy.resolve(app)? {
                            age_preferences::Resolution::Unsupported(_) => AgeChecked::AgeUnsupported,
                            resolution => batch.check_foreground(app, &policy, |source| {
                                let tracked = load(&path).ok().and_then(|apps| apps.into_iter().find(|a| a.repo == source.repo));
                                let current = std::fs::read(&age_path).ok().filter(|bytes| bytes == &age_bytes).map(|_| Arc::clone(&policy));
                                Authority { clock: clock(), allows_metadata: true, tracked, policy: current }
                            }, |request| {
                                let url = request.url();
                                let api_path = url.path();
                                calls.lock().unwrap().push((app.repo.key(), api_path.into()));
                                let mut headers = HeaderMap::new();
                                let (status, body) = if api_path.ends_with("/license") {
                                    assert_eq!(url.query_pairs().next().unwrap().1, "refs/tags/v2");
                                    if rate_limit {
                                        headers.insert("retry-after", HeaderValue::from_static("120"));
                                        (429, Vec::new())
                                    } else {
                                        (200, serde_json::to_vec(&json!({"path":"LICENSE", "html_url":format!("https://github.com/{}/blob/refs/tags/v2/LICENSE", app.repo.project()), "license":{"spdx_id":"MIT"}})).unwrap())
                                    }
                                } else {
                                    assert!(api_path.ends_with("/releases/latest"));
                                    let time = if matches!(resolution, age_preferences::Resolution::Off) { "2070-05-01T00:00:00Z" } else { "2020-05-01T00:00:00Z" };
                                    let json = String::from_utf8(fixture_metadata("v2", Some(time))).unwrap();
                                    (200, json.replace("qa/local-package-fixture", &app.repo.project()).into_bytes())
                                };
                                Ok(Response { status, headers, body: Cursor::new(body) })
                            }).map_err(|error| match error {
                                CheckError::Held(Hold::Cooldown { .. }) => "GitHub paused this metadata check. A new eligible check is required.".into(),
                                other => format!("Offline fixture check held: {other:?}"),
                            })?,
                        };
                        ForegroundRelease::from_age(app, Arc::clone(&policy), observed_at, outcome)
                    }).collect::<Vec<_>>())
                });
                let Ok(Some(outcomes)) = outcomes else { return; };
                for (index, outcome) in outcomes.into_iter().enumerate() {
                    if !emit(index, outcome) { return; }
                }
            });
        };
        let settle = |ui: &mut Ui| {
            let finish = Instant::now() + Duration::from_secs(8);
            while ui.pending.is_some() && Instant::now() < finish {
                ui.poll();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                ui.pending.is_none(),
                "foreground fixture worker did not finish"
            );
        };
        let pick = |ui: &mut Ui, i| {
            let position = view::find_app_row(&ui.app_rows, i, None).unwrap();
            send(ui.h(APPS), LB_SETCURSEL, position, 0);
            ui.command(APPS, LBN_SELCHANGE as u16);
        };
        launch(&mut ui, apps.to_vec(), false);
        settle(&mut ui);
        assert_eq!((ui.completed, ui.discarded), (3, 0));
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>(),
            [
                eligible.repo.key(),
                eligible.repo.key(),
                off.repo.key(),
                off.repo.key()
            ]
        );
        pick(&mut ui, 1);
        assert_eq!(ui.visible_release(&off).unwrap().1, AgeStatus::Off);
        assert!(row(ui.h(ASSETS), 1).contains("Recommended: authored-setup-x64.exe"));
        pick(&mut ui, 2);
        assert!(
            control_text(ui.controls[12])
                .contains("does not yet support the configured minimum age")
        );
        assert_eq!(send(ui.h(ASSETS), LB_GETCOUNT, 0, 0), 0);
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        pick(&mut ui, 0);
        assert_eq!(
            ui.visible_release(&eligible).unwrap().1,
            AgeStatus::MeetsMinimum
        );
        let review = ui.releases[&eligible.repo.key()]
            .start_review(&eligible, 1, ui.release().unwrap().assets[1].clone())
            .unwrap();
        assert!(ui.review_can_install(&review));
        if std::env::var_os("OBTAINIUM_QA_SHOW_ROUTED_AGE").is_some() {
            unsafe {
                ShowWindow(window, SW_SHOW);
                UpdateWindow(window);
            }
            std::thread::sleep(Duration::from_secs(4));
        }

        // Reconcile a late completion after the tracked selection options
        // have changed in memory. It must not replace the exact old review.
        launch(&mut ui, vec![eligible.clone()], false);
        assert!(!ui.review_can_install(&review));
        ui.tracked[0].options.include_prereleases = true;
        settle(&mut ui);
        assert_eq!((ui.completed, ui.discarded), (1, 1));
        ui.tracked[0] = eligible.clone();
        assert!(ui.release().is_none());

        launch(&mut ui, vec![eligible.clone()], true);
        settle(&mut ui);
        assert!(control_text(ui.controls[12]).contains("GitHub paused this metadata check"));
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        assert_eq!(unsafe { IsWindowEnabled(ui.h(RECORD)) }, 0);
        let sent = calls.lock().unwrap().len();
        launch(&mut ui, vec![eligible.clone()], true);
        settle(&mut ui);
        assert_eq!(calls.lock().unwrap().len(), sent);
        assert!(ui.release().is_none());
        assert!(ui.install.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), tracked_bytes);
        assert_eq!(std::fs::read(&age_path).unwrap(), age_bytes);
        unsafe {
            DestroyWindow(window);
        }
        drop(ui);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn age_preference_preview_cancels_or_saves_locally_and_invalidates_package_review() {
        use obtainium_windows::age_preferences::{Edit, Preview, Profile};
        let root =
            std::env::temp_dir().join(format!("obtainium-age-editor-qa-{}", crate::run_id()));
        std::fs::create_dir(&root).unwrap();
        let apps_path = root.join("apps.json");
        let settings = root.join("release-age.json");
        let app = fixture_app();
        let mut unsupported = app.clone();
        unsupported.repo = Repo::parse("https://codeberg.org/qa/local-package-fixture").unwrap();
        save(&apps_path, &[app.clone(), unsupported.clone()]).unwrap();
        let original = std::fs::read(&apps_path).unwrap();
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Obtainium age settings QA fixture").as_ptr(),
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
        let mut ui = Ui::open_profile(window, Some(apps_path.clone()));
        ui.fixture_no_io = true;
        ui.device = Device {
            host: Some(Architecture::X64),
            process: Some(Architecture::X64),
            ..Device::default()
        };
        let key = app.repo.key();
        ui.releases.insert(key.clone(), reply(&app, "v2", true));
        ui.layout();
        ui.refresh_list();
        let review = ui.releases[&key]
            .start_review(&app, 1, ui.release().unwrap().assets[1].clone())
            .unwrap();
        assert!(ui.review_can_install(&review));
        assert!(ui.legacy_background_allowed());
        ui.background_report = Some(background::scan(std::slice::from_ref(&app), |_| {
            Ok("legacy".into())
        }));
        let preview = Preview::prepare(&root, &ui.tracked, Edit::GlobalDays(7)).unwrap();
        assert_eq!(
            preview.impact().unsupported_sources,
            [unsupported.repo.key()]
        );
        if std::env::var_os("OBTAINIUM_QA_SHOW_AGE_SETTINGS").is_some() {
            unsafe {
                ShowWindow(window, SW_SHOW);
                UpdateWindow(window);
            }
            let choice = msg(
                window,
                &preview.summary(),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            );
            assert_eq!(choice, IDNO, "dismiss this fixture with No");
        }
        assert!(!ui.apply_age_fixture_preview(preview, false).unwrap());
        assert!(ui.review_can_install(&review));
        assert!(!settings.exists());
        assert!(ui.background_report.is_some());
        let preview = Preview::prepare(&root, &ui.tracked, Edit::GlobalDays(7)).unwrap();
        assert!(ui.apply_age_fixture_preview(preview, true).unwrap());
        assert_eq!(Profile::read(&root).unwrap().preferences.default_days(), 7);
        assert!(ui.pending.is_none());
        assert!(!ui.legacy_background_allowed());
        assert!(ui.background_report.is_none());
        ui.start(vec![app.clone()]);
        assert!(ui.banner.contains("No source was checked"));
        assert!(ui.pending.is_none());
        ui.showing_background = true;
        ui.refresh_detail();
        assert!(control_text(ui.h(NOTES_TEXT)).contains("No update hints are shown"));
        if std::env::var_os("OBTAINIUM_QA_SHOW_AGE_BACKGROUND").is_some() {
            unsafe {
                ShowWindow(window, SW_SHOW);
                UpdateWindow(window);
            }
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
        ui.showing_background = false;
        ui.refresh_detail();
        assert!(ui.install.is_none());
        assert!(!ui.review_can_install(&review));
        assert!(!ui.package_rows_ok.get());
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        let epoch = Arc::clone(ui.age_preferences.as_ref().unwrap());
        let no_change = Preview::prepare(&root, &ui.tracked, Edit::GlobalDays(7)).unwrap();
        assert!(!ui.apply_age_fixture_preview(no_change, true).unwrap());
        assert!(Arc::ptr_eq(ui.age_preferences.as_ref().unwrap(), &epoch));
        let preview = Preview::prepare(&root, &ui.tracked, Edit::GlobalDays(0)).unwrap();
        std::fs::write(&settings, b"unknown update").unwrap();
        assert!(ui.apply_age_fixture_preview(preview, true).is_err());
        assert_eq!(std::fs::read(&settings).unwrap(), b"unknown update");
        assert!(ui.age_profile_blocked);
        ui.releases.insert(key, reply(&app, "v3", true));
        ui.refresh_detail();
        assert_eq!(unsafe { IsWindowEnabled(ui.h(DOWNLOAD)) }, 0);
        assert_eq!(std::fs::read(&apps_path).unwrap(), original);
        assert!(!ui.review_can_install(&review));
        assert!(ui.pending.is_none());
        unsafe {
            DestroyWindow(window);
        }
        drop(ui);
        std::fs::remove_dir_all(root).unwrap();
    }
}
