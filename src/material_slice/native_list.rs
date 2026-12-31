//! Separate owner-drawn Win32 LISTBOX probe. No Material UI or product
//! state changes: this tests whether a standard HWND can own real input and
//! accessibility while the app owns only its row drawing.
use super::{Window, wide};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{
        COLOR_WINDOW, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DrawTextW, FillRect, GetSysColorBrush,
        UpdateWindow,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_FOCUS},
        Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_DOWN, VK_UP},
        WindowsAndMessaging::*,
    },
};

const APP_LIST: usize = 101;
const ROWS: [&str; 2] = [
    "PowerToys, latest version 1.0",
    "Example Notes, latest version 2.0",
];
const CLASS: &str = "ObtainiumMaterialNativeListQA";

#[derive(Default)]
struct InputState {
    selections: Cell<u32>,
    draws: Cell<u32>,
    focus_draws: Cell<u32>,
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match message {
        WM_NCCREATE => unsafe {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            DefWindowProcW(window, message, wp, lp)
        },
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            DefWindowProcW(window, message, wp, lp)
        },
        WM_MEASUREITEM if wp == APP_LIST && lp != 0 => {
            unsafe {
                (*(lp as *mut MEASUREITEMSTRUCT)).itemHeight = 32;
            }
            1
        }
        WM_DRAWITEM if wp == APP_LIST && lp != 0 => unsafe {
            let item = &*(lp as *const DRAWITEMSTRUCT);
            if let Some(state) =
                (GetWindowLongPtrW(window, GWLP_USERDATA) as *const InputState).as_ref()
            {
                state.draws.set(state.draws.get() + 1);
                if item.itemState & ODS_FOCUS != 0 {
                    state.focus_draws.set(state.focus_draws.get() + 1);
                }
            }
            // The renderer here is deliberately minimal. HWND semantics are
            // being tested, not the Material row appearance.
            FillRect(item.hDC, &item.rcItem, GetSysColorBrush(COLOR_WINDOW));
            if let Some(row) = ROWS.get(item.itemID as usize) {
                let text = wide(row);
                let mut bounds = item.rcItem;
                bounds.left += 6;
                DrawTextW(
                    item.hDC,
                    text.as_ptr(),
                    text.len() as i32 - 1,
                    &mut bounds,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
            }
            1
        },
        WM_COMMAND
            if wp as u16 as usize == APP_LIST && (wp >> 16) as u16 as u32 == LBN_SELCHANGE =>
        unsafe {
            if let Some(state) =
                (GetWindowLongPtrW(window, GWLP_USERDATA) as *const InputState).as_ref()
            {
                state.selections.set(state.selections.get() + 1);
            }
            0
        },
        _ => unsafe { DefWindowProcW(window, message, wp, lp) },
    }
}

struct Probe<'a> {
    top: Window,
    list: HWND,
    // Holds the borrow while HWND messages can access its shared Cells.
    input: &'a InputState,
}
impl<'a> Probe<'a> {
    fn create(input: &'a InputState, owner_draw: bool) -> Self {
        static CLASS_ATOM: OnceLock<u16> = OnceLock::new();
        let class = wide(CLASS);
        let title = wide("Obtainium owner-drawn list semantics QA");
        let listbox = wide("LISTBOX");
        unsafe {
            let module = GetModuleHandleW(null());
            assert_ne!(
                *CLASS_ATOM.get_or_init(|| RegisterClassW(&WNDCLASSW {
                    hInstance: module,
                    lpfnWndProc: Some(window_proc),
                    lpszClassName: class.as_ptr(),
                    ..Default::default()
                })),
                0
            );
            let top = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                72,
                66,
                400,
                170,
                null_mut(),
                null_mut(),
                module,
                (&raw const *input).cast(),
            );
            assert!(!top.is_null());
            let top = Window(top);
            let list = CreateWindowExW(
                0,
                listbox.as_ptr(),
                null(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_TABSTOP
                    | (LBS_NOTIFY | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32
                    | if owner_draw {
                        LBS_OWNERDRAWFIXED as u32
                    } else {
                        0
                    },
                12,
                12,
                350,
                90,
                top.0,
                APP_LIST as _,
                module,
                null(),
            );
            assert!(!list.is_null());
            for (index, row) in ROWS.iter().enumerate() {
                assert_eq!(
                    SendMessageW(list, LB_ADDSTRING, 0, wide(row).as_ptr() as isize),
                    index as isize
                );
            }
            ShowWindow(top.0, SW_SHOW);
            UpdateWindow(top.0);
            UpdateWindow(list);
            Self { top, list, input }
        }
    }
    fn select_first(&self) {
        unsafe {
            assert_eq!(SendMessageW(self.list, LB_SETCURSEL, 0, 0), 0);
            SetFocus(self.list);
            assert_eq!(GetFocus(), self.list);
            UpdateWindow(self.list);
        }
    }
}

#[test]
#[ignore = "requires a disposable GUI session; shows a small QA window and focuses its list"]
fn native_list_keeps_strings_keyboard_and_selection_notifications() {
    let input = InputState::default();
    let probe = Probe::create(&input, true);
    probe.select_first();
    unsafe {
        assert_eq!(GetDlgItem(probe.top.0, APP_LIST as i32), probe.list);
        for (index, expected) in ROWS.iter().enumerate() {
            let length = SendMessageW(probe.list, LB_GETTEXTLEN, index, 0);
            assert!(length > 0);
            let mut buffer = vec![0u16; length as usize + 1];
            assert_eq!(
                SendMessageW(probe.list, LB_GETTEXT, index, buffer.as_mut_ptr() as isize),
                length
            );
            assert_eq!(
                String::from_utf16(&buffer[..length as usize]).unwrap(),
                *expected
            );
        }
        SendMessageW(probe.list, WM_KEYDOWN, VK_DOWN as usize, 1);
        SendMessageW(probe.list, WM_KEYUP, VK_DOWN as usize, 1);
        assert_eq!(SendMessageW(probe.list, LB_GETCURSEL, 0, 0), 1);
        SendMessageW(probe.list, WM_KEYDOWN, VK_UP as usize, 1);
        SendMessageW(probe.list, WM_KEYUP, VK_UP as usize, 1);
        assert_eq!(SendMessageW(probe.list, LB_GETCURSEL, 0, 0), 0);
        assert_eq!(probe.input.selections.get(), 2);
        assert!(probe.input.draws.get() >= ROWS.len() as u32);
        assert!(probe.input.focus_draws.get() > 0);
    }
}

fn inspect_uia(handle: usize) -> windows::core::Result<()> {
    use windows::Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Accessibility::{
            CUIAutomation, IUIAutomation, IUIAutomationSelectionItemPattern, TreeScope_Children,
            UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_SelectionItemPatternId,
        },
    };
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _com = Com;
        let client: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let list = client.ElementFromHandle(HWND(handle as *mut _))?;
        let role = list.CurrentControlType()?;
        eprintln!(
            "UIA control type: {} (List expected {})",
            role.0, UIA_ListControlTypeId.0
        );
        if role != UIA_ListControlTypeId {
            return Err(windows::core::Error::new(
                windows::core::HRESULT(0x80004005u32 as i32),
                format!(
                    "Expected UIA List ({}), got {}",
                    UIA_ListControlTypeId.0, role.0
                ),
            ));
        }
        let all = client.CreateTrueCondition()?;
        let first = list.FindFirst(TreeScope_Children, &all)?;
        assert_eq!(first.CurrentControlType()?, UIA_ListItemControlTypeId);
        assert_eq!(first.CurrentName()?.to_string(), ROWS[0]);
        let selection: IUIAutomationSelectionItemPattern =
            first.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
        assert!(selection.CurrentIsSelected()?.as_bool());
        Ok(())
    }
}

#[test]
#[ignore = "requires a disposable GUI session with Win32 UI Automation proxies"]
fn native_list_automation_reports_list_named_row_and_selection() {
    let input = InputState::default();
    // Compare with an uncustomized Win32 LISTBOX on the same host rather
    // than mistaking a missing platform proxy for an owner-draw issue.
    let owner_draw = std::env::var_os("OBTAINIUM_QA_STANDARD_LIST").is_none();
    let probe = Probe::create(&input, owner_draw);
    probe.select_first();
    query_client(probe.list, inspect_uia).expect("UI Automation list proxy");
}

fn inspect_msaa(handle: usize) -> windows::core::Result<()> {
    use std::mem::ManuallyDrop;
    use windows::{
        Win32::{
            Foundation::HWND,
            System::{
                Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
                Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4},
            },
            UI::Accessibility::{AccessibleObjectFromWindow, IAccessible},
        },
        core::Interface,
    };
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _com = Com;
        let mut raw = null_mut();
        AccessibleObjectFromWindow(
            HWND(handle as *mut _),
            OBJID_CLIENT as u32,
            &IAccessible::IID,
            &mut raw,
        )?;
        assert!(!raw.is_null());
        let accessible = IAccessible::from_raw(raw);
        let count = accessible.accChildCount()?;
        eprintln!("MSAA child count: {count} ({} expected)", ROWS.len());
        if count != ROWS.len() as i32 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x80004005u32 as i32,
            )));
        }
        for (index, expected) in ROWS.iter().enumerate() {
            let child_id = VARIANT {
                Anonymous: VARIANT_0 {
                    Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                        vt: VT_I4,
                        Anonymous: VARIANT_0_0_0 {
                            lVal: index as i32 + 1,
                        },
                        ..Default::default()
                    }),
                },
            };
            assert_eq!(accessible.get_accName(&child_id)?.to_string(), *expected);
        }
        Ok(())
    }
}

#[test]
#[ignore = "requires a disposable GUI session with Win32 MSAA proxies"]
fn native_list_msaa_exposes_both_owner_drawn_names() {
    let input = InputState::default();
    let owner_draw = std::env::var_os("OBTAINIUM_QA_STANDARD_LIST").is_none();
    let probe = Probe::create(&input, owner_draw);
    query_client(probe.list, inspect_msaa).expect("MSAA named list items");
}

pub(super) fn query_client(
    list: HWND,
    inspect: fn(usize) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    let (tx, rx) = mpsc::sync_channel(1);
    let handle = list as usize;
    let client = std::thread::spawn(move || {
        tx.send(inspect(handle)).ok();
    });
    // Microsoft requires a separate MTA client for one's own UI. Keep
    // dispatching the owner thread's messages during the client query.
    let start = Instant::now();
    let mut message = MSG::default();
    loop {
        match rx.try_recv() {
            Ok(result) => {
                client.join().unwrap();
                return result;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                client.join().unwrap();
                panic!("UI Automation client returned no result");
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "UI Automation client timed out"
        );
        while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}
