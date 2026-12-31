//! Offline Add overlay proof, matching the confirmed first-build layout.
//! The only native input is an EDIT. Add returns text in memory and never
//! resolves a source, opens a URL, changes a profile, or performs a download.
use super::{Bounds, Brightness, Layout, Palette, Scene, wide};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        AddFontResourceExW, CLEARTYPE_QUALITY, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
        DeleteObject, FR_PRIVATE, HBRUSH, HDC, HFONT, InvalidateRect, OUT_TT_PRECIS,
        RemoveFontResourceExW, SetBkColor, SetTextColor, UpdateWindow,
    },
    Graphics::Gdi::{
        DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DrawTextW, GetDC,
        ReleaseDC, SelectObject, SetBkMode, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{EM_REPLACESEL, EM_SETLIMITTEXT, EM_SETMARGINS},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_ESCAPE, VK_RETURN},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const MAX_SOURCE_LENGTH: usize = 2048;
const INPUT: usize = 104;
const EDIT_CUE: usize = 1;
const CUE: &str = "https://github.com/owner/repository";

unsafe extern "system" fn edit_subclass(
    edit: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    context: usize,
) -> LRESULT {
    if message == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(edit, Some(edit_subclass), id);
        }
        return unsafe { DefSubclassProc(edit, message, wp, lp) };
    }
    let may_change_text = matches!(
        message,
        WM_SETTEXT
            | WM_CHAR
            | WM_CLEAR
            | WM_CUT
            | WM_PASTE
            | WM_UNDO
            | EM_REPLACESEL
            | WM_KEYDOWN
            | WM_IME_COMPOSITION
    );
    let was_empty = may_change_text && unsafe { GetWindowTextLengthW(edit) } == 0;
    let result = unsafe { DefSubclassProc(edit, message, wp, lp) };
    if may_change_text && was_empty != (unsafe { GetWindowTextLengthW(edit) } == 0) {
        unsafe {
            InvalidateRect(edit, null(), 1);
        }
    }
    if message == WM_PAINT
        && let Some(overlay) = unsafe { (context as *const Overlay).as_ref() }
        && unsafe { GetWindowTextLengthW(edit) } == 0
    {
        overlay.paint_cue(edit);
    }
    result
}

#[derive(Clone, Copy)]
struct Geometry {
    x: f32,
    y: f32,
    width: f32,
}
impl Geometry {
    fn for_layout(layout: Layout) -> Option<Self> {
        if layout.width < 400.0 || layout.height < 346.0 {
            return None;
        }
        let width = 508.0f32.min(layout.width - 34.0);
        Some(Self {
            x: (layout.width - width) * 0.5,
            y: (layout.height - 310.0) * 0.5 + 6.0,
            width,
        })
    }
    fn region(self, x: f32, y: f32, right: f32, bottom: f32) -> Bounds {
        Bounds(self.x + x, self.y + y, self.x + right, self.y + bottom)
    }
    fn field(self) -> Bounds {
        self.region(24.0, 69.0, self.width - 24.0, 133.0)
    }
    fn edit(self) -> Bounds {
        self.region(43.0, 99.0, self.width - 40.0, 123.0)
    }
    fn cancel(self) -> Bounds {
        self.region(self.width - 176.0, 244.0, self.width - 105.0, 285.0)
    }
    fn add(self) -> Bounds {
        self.region(self.width - 101.0, 244.0, self.width - 24.0, 285.0)
    }
}

fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff) << 16 | (rgb & 0x00ff00) | (rgb >> 16)
}

pub(super) struct Overlay {
    shown: Cell<bool>,
    edit: Cell<HWND>,
    font: Cell<HFONT>,
    private_font: Vec<u16>,
    field_brush: HBRUSH,
    field_color: u32,
    text_color: u32,
    dialog_color: u32,
    staged: RefCell<Option<String>>,
}
impl Overlay {
    pub(super) fn new(path: &[u16], brightness: Brightness) -> Self {
        let (dialog_color, field_color, text_color) = match brightness {
            Brightness::Light => (0xece6ee, 0xe7e0e8, 0x49454f),
            Brightness::Dark => (0x28242f, 0x302b37, 0xcbc4cf),
        };
        let brush = unsafe { CreateSolidBrush(colorref(field_color)) };
        assert!(!brush.is_null());
        if unsafe { AddFontResourceExW(path.as_ptr(), FR_PRIVATE, null()) } <= 0 {
            unsafe {
                DeleteObject(brush);
            }
            panic!("GDI could not load the process-private Montserrat fixture font");
        }
        Self {
            shown: Cell::new(false),
            edit: Cell::new(null_mut()),
            font: Cell::new(null_mut()),
            private_font: path.to_vec(),
            field_brush: brush,
            field_color,
            text_color,
            dialog_color,
            staged: RefCell::new(None),
        }
    }
    pub(super) fn install(&self, parent: HWND) {
        let edit = unsafe {
            CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                null(),
                WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                0,
                0,
                0,
                0,
                parent,
                INPUT as _,
                GetModuleHandleW(null()),
                null(),
            )
        };
        assert!(!edit.is_null());
        self.edit.set(edit);
        let scale = unsafe { GetDpiForWindow(parent) }.max(96) as f32 / 96.0;
        let font = unsafe {
            CreateFontW(
                -(16.0 * scale).round() as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                OUT_TT_PRECIS.into(),
                0,
                CLEARTYPE_QUALITY.into(),
                0,
                wide("Montserrat").as_ptr(),
            )
        };
        assert!(!font.is_null());
        self.font.set(font);
        unsafe {
            SendMessageW(edit, WM_SETFONT, font as usize, 0);
            SendMessageW(
                edit,
                EM_SETMARGINS,
                (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
                0,
            );
            SendMessageW(edit, EM_SETLIMITTEXT, MAX_SOURCE_LENGTH, 0);
            assert_ne!(
                SetWindowSubclass(
                    edit,
                    Some(edit_subclass),
                    EDIT_CUE,
                    self as *const Self as usize
                ),
                0
            );
        }
        self.position_edit(parent);
    }
    pub(super) fn paint(&self, scene: &mut Scene, layout: Layout, p: Palette) {
        if !self.shown.get() {
            return;
        }
        let Some(g) = Geometry::for_layout(layout) else {
            return;
        };
        scene.push(7, 0x0, Bounds(0.0, 0.0, layout.width, layout.height), 0.54);
        scene.fill(self.dialog_color, g.region(0.0, 0.0, g.width, 310.0), 29.0);
        scene.label(
            "Add app",
            p.ink,
            g.region(24.0, 19.0, g.width - 24.0, 61.0),
            24.0,
        );
        scene.rectangle(self.field_color, g.field());
        scene.label(
            "App source URL",
            p.primary,
            g.region(43.0, 79.0, g.width - 43.0, 102.0),
            12.0,
        );
        scene.centered(
            "GitHub, GitLab.com, Codeberg, SourceForge, and publisher feeds",
            p.quiet,
            g.region(26.0, 136.0, g.width - 26.0, 171.0),
            if g.width < 480.0 { 11.0 } else { 13.0 },
        );
        scene.label(
            "Additional options",
            p.ink,
            g.region(40.0, 174.0, g.width - 88.0, 225.0),
            15.0,
        );
        scene.line(
            p.quiet,
            g.region(g.width - 65.0, 195.0, g.width - 60.0, 200.0),
            1.5,
        );
        scene.line(
            p.quiet,
            g.region(g.width - 60.0, 200.0, g.width - 55.0, 195.0),
            1.5,
        );
        scene.centered("Cancel", p.primary, g.cancel(), 14.0);
        scene.fill(p.primary, g.add(), 21.0);
        scene.centered("Add", p.on_primary, g.add(), 14.0);
    }
    pub(super) fn position_edit(&self, parent: HWND) {
        let edit = self.edit.get();
        if edit.is_null() {
            return;
        }
        let mut rc = RECT::default();
        if unsafe { GetClientRect(parent, &mut rc) } == 0 {
            return;
        }
        let scale = unsafe { GetDpiForWindow(parent) }.max(96) as f32 / 96.0;
        let layout = Layout::new(rc.right as f32 / scale, rc.bottom as f32 / scale);
        let Some(g) = Geometry::for_layout(layout) else {
            unsafe {
                ShowWindow(edit, SW_HIDE);
            }
            return;
        };
        let Bounds(x, y, r, b) = g.edit();
        unsafe {
            SetWindowPos(
                edit,
                null_mut(),
                (x * scale).round() as i32,
                (y * scale).round() as i32,
                ((r - x) * scale).round() as i32,
                ((b - y) * scale).round() as i32,
                SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | if self.shown.get() {
                        SWP_SHOWWINDOW
                    } else {
                        SWP_HIDEWINDOW
                    },
            );
        }
    }
    fn paint_cue(&self, edit: HWND) {
        let mut rc = RECT::default();
        let font = self.font.get();
        if font.is_null() || unsafe { GetClientRect(edit, &mut rc) } == 0 {
            return;
        }
        let cue = wide(CUE);
        unsafe {
            let dc = GetDC(edit);
            if dc.is_null() {
                return;
            }
            let caret_hidden = GetFocus() == edit && HideCaret(edit) != 0;
            let previous = SelectObject(dc, font);
            let old_color = SetTextColor(dc, colorref(self.text_color));
            let old_mode = SetBkMode(dc, TRANSPARENT as i32);
            // The input itself is still empty. Reserve the caret column,
            // then paint only the visual cue with the chosen theme contrast.
            rc.left += 1;
            DrawTextW(
                dc,
                cue.as_ptr(),
                cue.len() as i32 - 1,
                &mut rc,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SetBkMode(dc, old_mode);
            SetTextColor(dc, old_color);
            if !previous.is_null() {
                SelectObject(dc, previous);
            }
            if caret_hidden {
                ShowCaret(edit);
            }
            ReleaseDC(edit, dc);
        }
    }
    fn paint_parent(&self, parent: HWND) {
        unsafe {
            InvalidateRect(parent, null(), 0);
            UpdateWindow(parent);
            if self.shown.get() {
                let edit = self.edit.get();
                InvalidateRect(edit, null(), 0);
                UpdateWindow(edit);
            }
        }
    }
    fn open(&self, parent: HWND) {
        if let Ok(mut staged) = self.staged.try_borrow_mut() {
            *staged = None;
        }
        self.shown.set(true);
        self.position_edit(parent);
        unsafe {
            SetWindowTextW(self.edit.get(), wide("").as_ptr());
            SetFocus(self.edit.get());
        }
        self.paint_parent(parent);
    }
    fn close(&self, parent: HWND, submit: bool) {
        let edit = self.edit.get();
        let value = if submit {
            let length = unsafe { GetWindowTextLengthW(edit) } as usize;
            if length == 0 || length > MAX_SOURCE_LENGTH {
                return;
            }
            let mut text = vec![0u16; length + 1];
            let count =
                unsafe { GetWindowTextW(edit, text.as_mut_ptr(), text.len() as i32) } as usize;
            if count == 0 || count > length {
                return;
            }
            Some(String::from_utf16_lossy(&text[..count]))
        } else {
            None
        };
        if let Ok(mut staged) = self.staged.try_borrow_mut() {
            *staged = value;
        }
        self.shown.set(false);
        unsafe {
            ShowWindow(edit, SW_HIDE);
            SetFocus(parent);
        }
        self.paint_parent(parent);
    }
    pub(super) fn click(&self, parent: HWND, layout: Layout, x: f32, y: f32) {
        let Some(g) = Geometry::for_layout(layout) else {
            return;
        };
        if self.shown.get() {
            if g.cancel().contains(x, y) {
                self.close(parent, false);
            } else if g.add().contains(x, y) {
                self.close(parent, true);
            }
        } else {
            let left = layout.split.unwrap_or_else(|| {
                let pane = super::compact::Viewport::new(layout.width);
                pane.left + pane.width
            });
            if Bounds(
                left - 112.0,
                layout.height - 59.0,
                left - 16.0,
                layout.height - 5.0,
            )
            .contains(x, y)
            {
                self.open(parent);
            }
        }
    }
    pub(super) fn route_edit_key(&self, parent: HWND, msg: &MSG) -> bool {
        if !self.shown.get() || msg.hwnd != self.edit.get() || msg.message != WM_KEYDOWN {
            return false;
        }
        match msg.wParam as u16 {
            VK_ESCAPE => {
                self.close(parent, false);
                true
            }
            VK_RETURN => {
                self.close(parent, true);
                true
            }
            _ => false,
        }
    }
    pub(super) fn edit_color(&self, dc: WPARAM, edit: LPARAM) -> Option<LRESULT> {
        if edit as HWND != self.edit.get() {
            return None;
        }
        unsafe {
            SetTextColor(dc as HDC, colorref(self.text_color));
            SetBkColor(dc as HDC, colorref(self.field_color));
        }
        Some(self.field_brush as LRESULT)
    }
    pub(super) fn exercise(&self, parent: HWND) {
        let edit = self.edit.get();
        let mut bounds = RECT::default();
        assert_ne!(unsafe { GetClientRect(parent, &mut bounds) }, 0);
        let scale = unsafe { GetDpiForWindow(parent) }.max(96) as f32 / 96.0;
        let layout = Layout::new(bounds.right as f32 / scale, bounds.bottom as f32 / scale);
        let left = layout.split.unwrap_or_else(|| {
            let pane = super::compact::Viewport::new(layout.width);
            pane.left + pane.width
        });
        self.click(parent, layout, left - 50.0, layout.height - 32.0);
        assert!(self.shown.get());
        assert_eq!(unsafe { GetFocus() }, edit);
        assert_eq!(
            unsafe { GetWindowTextLengthW(edit) },
            0,
            "visual cue must not be the edit value"
        );
        let sample = "https://example.invalid/owner/project";
        for unit in sample.encode_utf16() {
            unsafe {
                SendMessageW(edit, WM_CHAR, unit as usize, 1);
            }
        }
        let message = MSG {
            hwnd: edit,
            message: WM_KEYDOWN,
            wParam: VK_RETURN as usize,
            ..Default::default()
        };
        assert!(self.route_edit_key(parent, &message));
        assert_eq!(self.staged.borrow().as_deref(), Some(sample));
        self.open(parent);
        let message = MSG {
            wParam: VK_ESCAPE as usize,
            ..message
        };
        assert!(self.route_edit_key(parent, &message));
        assert!(!self.shown.get());
        assert!(self.staged.borrow().is_none());
        self.open(parent);
        let g = Geometry::for_layout(layout).unwrap();
        let Bounds(x, y, right, bottom) = g.cancel();
        self.click(parent, layout, (x + right) * 0.5, (y + bottom) * 0.5);
        assert!(!self.shown.get());
        self.open(parent);
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        // The parent Window owner drops first, including the child EDIT.
        unsafe {
            let font = self.font.get();
            if !font.is_null() {
                DeleteObject(font);
            }
            DeleteObject(self.field_brush);
            RemoveFontResourceExW(self.private_font.as_ptr(), FR_PRIVATE, null());
        }
    }
}

#[test]
fn add_dialog_has_a_centered_bounded_source_field() {
    let g = Geometry::for_layout(Layout::new(1251.0, 675.0)).unwrap();
    assert_eq!((g.x, g.width), (371.5, 508.0));
    let Bounds(a, b, c, d) = g.edit();
    assert!(g.field().contains(a, b));
    assert!(g.field().contains(c - 1.0, d - 1.0));
    assert!(Geometry::for_layout(Layout::new(360.0, 300.0)).is_none());
}
