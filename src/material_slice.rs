//! Offline Win32 content-shell slice only. All rows are authored and there
//! is no production entry point, profile IO, connector or installer action.
#[path = "material_slice/add_dialog.rs"]
mod add_dialog;
#[path = "material_slice/checked.rs"]
mod checked;
#[path = "material_slice/compact.rs"]
mod compact;
#[path = "material_slice/library_screen.rs"]
mod library_screen;
#[path = "material_slice/native_list.rs"]
mod native_list;
#[path = "material_slice/system_theme.rs"]
mod system_theme;

use obtainium_windows::{
    appearance::{Brightness, ThemeChoice},
    material_view::AppCard,
};
use std::{
    cell::Cell,
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    ptr::null_mut,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT, UpdateWindow},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{
            AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
            GetDpiForWindow, SetProcessDpiAwarenessContext,
        },
        Input::KeyboardAndMouse::{
            GetKeyState, VK_BACK, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_NEXT, VK_PRIOR, VK_SHIFT,
            VK_UP,
        },
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy)]
struct Palette {
    surface: u32,
    card: u32,
    field: u32,
    ink: u32,
    quiet: u32,
    outline: u32,
    rule: u32,
    selected: u32,
    fab: u32,
    on_fab: u32,
    primary: u32,
    on_primary: u32,
    mark: u32,
}
trait MaterialPalette {
    fn palette(self) -> Palette;
}
impl MaterialPalette for Brightness {
    fn palette(self) -> Palette {
        match self {
            Self::Light => Palette {
                surface: 0xfef7ff,
                card: 0xf8f1fa,
                field: 0xe7e0e8,
                ink: 0x1d1b20,
                quiet: 0x49454f,
                outline: 0x79747e,
                rule: 0xded6e2,
                selected: 0xe9def8,
                fab: 0xded1f4,
                on_fab: 0x332650,
                primary: 0x67548e,
                on_primary: 0xffffff,
                mark: 0xaa8bcf,
            },
            Self::Dark => Palette {
                surface: 0x151218,
                card: 0x1d1b20,
                field: 0x302b37,
                ink: 0xe7e0e8,
                quiet: 0xcbc4cf,
                outline: 0x95879e,
                rule: 0x3d3544,
                selected: 0x392c50,
                fab: 0x4f3d74,
                on_fab: 0xeadcff,
                primary: 0xd5bdf5,
                on_primary: 0x312243,
                mark: 0xc9a8ef,
            },
        }
    }
}

// Normalized outline of assets/graphics/icon.svg at upstream 9f0bb2c.
// The small fixture mark uses the exact outline and the current palette tint.
#[allow(clippy::approx_constant)] // These are sampled path coordinates.
const OBTAINIUM_MARK: &[[f32; 2]] = &[
    [0.6831, 0.9125],
    [0.5919, 0.8622],
    [0.2506, 0.6728],
    [0.1179, 0.5992],
    [0.0446, 0.5586],
    [0.0078, 0.5358],
    [0.0000, 0.5193],
    [0.0122, 0.4803],
    [0.0516, 0.3758],
    [0.0892, 0.2784],
    [0.1073, 0.2323],
    [0.1171, 0.2163],
    [0.1292, 0.2060],
    [0.2334, 0.1671],
    [0.3391, 0.1294],
    [0.3536, 0.1310],
    [0.3642, 0.1432],
    [0.3732, 0.1657],
    [0.3881, 0.2059],
    [0.4063, 0.2557],
    [0.4230, 0.3012],
    [0.4390, 0.3530],
    [0.4298, 0.3706],
    [0.4115, 0.3784],
    [0.3769, 0.3914],
    [0.3420, 0.4046],
    [0.3230, 0.4127],
    [0.3147, 0.4229],
    [0.3194, 0.4342],
    [0.3536, 0.4544],
    [0.4281, 0.4961],
    [0.5637, 0.5692],
    [0.5884, 0.5682],
    [0.6409, 0.4402],
    [0.6937, 0.3003],
    [0.6950, 0.2911],
    [0.6908, 0.2859],
    [0.6776, 0.2837],
    [0.6228, 0.3021],
    [0.5648, 0.3194],
    [0.5469, 0.3081],
    [0.5094, 0.2076],
    [0.4721, 0.1024],
    [0.4724, 0.0890],
    [0.4806, 0.0787],
    [0.5147, 0.0649],
    [0.5881, 0.0375],
    [0.6723, 0.0074],
    [0.7026, 0.0000],
    [0.7475, 0.0179],
    [0.9729, 0.1416],
    [0.9931, 0.1565],
    [1.0000, 0.1711],
    [0.9588, 0.2833],
    [0.8597, 0.5433],
    [0.7475, 0.8333],
    [0.7133, 0.9139],
    [0.7010, 0.9190],
    [0.6831, 0.9125],
];

#[derive(Clone, Copy)]
struct Bounds(f32, f32, f32, f32);
impl Bounds {
    fn contains(self, x: f32, y: f32) -> bool {
        self.0 <= x && x < self.2 && self.1 <= y && y < self.3
    }
}
#[repr(C)]
struct Command {
    shape: u32,
    rgb: u32,
    x: f32,
    y: f32,
    right: f32,
    bottom: f32,
    measure: f32,
    text: *const u16,
    len: u32,
    points: *const [f32; 2],
}

unsafe extern "C" {
    fn material_make(window: HWND, font: *const u16, bytes: u32, out: *mut *mut c_void) -> i32;
    fn material_paint(
        painter: *mut c_void,
        width: u32,
        height: u32,
        dpi: f32,
        ground: u32,
        commands: *const Command,
        count: u32,
    ) -> i32;
    fn material_drop(painter: *mut c_void);
}
struct Scene {
    // Each string owns a separate allocation, unchanged until painting ends.
    held: Vec<Vec<u16>>,
    commands: Vec<Command>,
}
impl Scene {
    fn new() -> Self {
        Self {
            held: Vec::new(),
            commands: Vec::new(),
        }
    }
    fn push(&mut self, shape: u32, color: u32, Bounds(x, y, right, bottom): Bounds, measure: f32) {
        self.commands.push(Command {
            shape,
            rgb: color,
            x,
            y,
            right,
            bottom,
            measure,
            text: std::ptr::null(),
            len: 0,
            points: std::ptr::null(),
        });
    }
    fn rectangle(&mut self, color: u32, bounds: Bounds) {
        self.push(0, color, bounds, 0.0);
    }
    fn fill(&mut self, color: u32, bounds: Bounds, radius: f32) {
        self.push(1, color, bounds, radius);
    }
    fn line(&mut self, color: u32, bounds: Bounds, width: f32) {
        self.push(2, color, bounds, width);
    }
    fn outline(&mut self, color: u32, bounds: Bounds, radius: f32) {
        self.push(4, color, bounds, radius);
    }
    fn ellipse(&mut self, color: u32, bounds: Bounds, width: f32) {
        self.push(5, color, bounds, width);
    }
    fn label(&mut self, text: &str, color: u32, bounds: Bounds, size: f32) {
        self.text(3, text, color, bounds, size);
    }
    fn centered(&mut self, text: &str, color: u32, bounds: Bounds, size: f32) {
        self.text(8, text, color, bounds, size);
    }
    fn text(&mut self, shape: u32, text: &str, color: u32, bounds: Bounds, size: f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let len = wide.len() as u32;
        let ptr = wide.as_ptr();
        self.held.push(wide);
        self.push(shape, color, bounds, size);
        if let Some(c) = self.commands.last_mut() {
            c.text = ptr;
            c.len = len;
        }
    }
    fn icon_plus(&mut self, rgb: u32, x: f32, y: f32) {
        self.line(rgb, Bounds(x - 7.0, y, x + 7.0, y), 1.7);
        self.line(rgb, Bounds(x, y - 7.0, x, y + 7.0), 1.7);
    }
    fn mark(&mut self, rgb: u32, x: f32, y: f32, side: f32) {
        self.push(6, rgb, Bounds(x, y, x + side, y + side), side);
        if let Some(c) = self.commands.last_mut() {
            c.points = OBTAINIUM_MARK.as_ptr();
            c.len = OBTAINIUM_MARK.len() as u32;
        }
    }
    fn refresh(&mut self, rgb: u32, x: f32, y: f32, r: f32) {
        let at = |angle: f32| (x + r * angle.cos(), y + r * angle.sin());
        let (mut x1, mut y1) = at(0.40);
        for segment in 1..=14 {
            let (x2, y2) = at(0.40 + 5.35 * segment as f32 / 14.0);
            self.line(rgb, Bounds(x1, y1, x2, y2), r * 0.25);
            (x1, y1) = (x2, y2);
        }
        self.line(rgb, Bounds(x1, y1, x1 - r * 0.66, y1), r * 0.25);
        self.line(rgb, Bounds(x1, y1, x1, y1 - r * 0.66), r * 0.25);
    }
    fn external(&mut self, rgb: u32, x: f32, y: f32) {
        for (a, b, c, d) in [
            (0., 0., 0., 11.),
            (0., 11., 11., 11.),
            (11., 11., 11., 6.),
            (0., 0., 5., 0.),
            (7., 0., 11., 0.),
            (11., 0., 11., 4.),
            (5., 6., 11., 0.),
        ] {
            self.line(rgb, Bounds(x + a, y + b, x + c, y + d), 1.2);
        }
    }
}

/// Top of the scrolling row band in the multi-row screen.
const LIST_TOP: f32 = 153.0;

#[derive(Clone, Copy)]
struct Layout {
    width: f32,
    height: f32,
    split: Option<f32>,
    row: Bounds,
}
impl Layout {
    fn new(width: f32, height: f32) -> Self {
        let split = (width >= compact::BREAKPOINT).then_some((width * 0.407).round());
        let row = match split {
            Some(split) => Bounds(14.0, 159.0, split - 14.0, 223.0),
            None => compact::Viewport::new(width).row(),
        };
        Self {
            width,
            height,
            split,
            row,
        }
    }
    /// A row moved `down` from the first one.
    fn row_bounds(self, down: f32) -> Bounds {
        let Bounds(x, y, right, bottom) = self.row;
        Bounds(x, y + down, right, bottom + down)
    }
    /// A category header in the multi-row proof: its name, count and a chevron
    /// pointing right when closed and down when open.
    fn row_heading(self, s: &mut Scene, p: Palette, down: f32, name: &str, collapsed: bool) {
        let left = self.split.unwrap_or(self.width);
        s.label(
            name,
            p.ink,
            Bounds(30.0, 176.0 + down, left - 60.0, 206.0 + down),
            15.0,
        );
        let (x, y) = (left - 50.0, 191.0 + down);
        let [a, b, c] = if collapsed {
            [(x - 2.0, y - 5.0), (x + 3.0, y), (x - 2.0, y + 5.0)]
        } else {
            [(x - 5.0, y - 2.0), (x, y + 3.0), (x + 5.0, y - 2.0)]
        };
        s.line(p.quiet, Bounds(a.0, a.1, b.0, b.1), 1.8);
        s.line(p.quiet, Bounds(b.0, b.1, c.0, c.1), 1.8);
    }
    fn row_card(
        self,
        s: &mut Scene,
        p: Palette,
        down: f32,
        selected: bool,
        [name, latest]: [&str; 2],
    ) {
        let left = self.split.unwrap_or(self.width);
        // Single-pane geometry is relative to the unshifted pane.
        let row = match self.split {
            Some(_) => self.row_bounds(down),
            None => Bounds(14.0, self.row.1 + down, left - 14.0, self.row.3 + down),
        };
        s.fill(if selected { p.selected } else { p.card }, row, 23.0);
        s.fill(
            p.field,
            Bounds(30.0, 170.0 + down, 72.0, 212.0 + down),
            13.0,
        );
        s.mark(p.mark, 41.0, 182.0 + down, 20.0);
        s.label(
            name,
            p.ink,
            Bounds(85.0, 169.0 + down, left - 60.0, 197.0 + down),
            15.0,
        );
        s.label(
            latest,
            p.quiet,
            Bounds(85.0, 193.0 + down, left - 60.0, 215.0 + down),
            13.0,
        );
        let x = left - 53.0;
        s.line(p.quiet, Bounds(x, 186.0 + down, x + 5.0, 191.0 + down), 1.8);
        s.line(p.quiet, Bounds(x + 5.0, 191.0 + down, x, 196.0 + down), 1.8);
    }
    fn scene(self, p: Palette, selected: bool) -> Scene {
        self.scene_fixture(p, selected, false)
    }
    fn scene_fixture(self, p: Palette, selected: bool, empty: bool) -> Scene {
        self.scene_with_card(p, selected, empty, None)
    }
    fn scene_with_card(
        self,
        p: Palette,
        selected: bool,
        empty: bool,
        card: Option<&AppCard>,
    ) -> Scene {
        self.centered_pane(|pane| pane.scene_body(p, selected, empty, card))
    }
    /// Draw a single pane at the capped content width, centered in the window.
    fn centered_pane(self, draw: impl FnOnce(Self) -> Scene) -> Scene {
        if self.split.is_some() || self.width <= compact::CONTENT_LIMIT {
            return draw(self);
        }
        let pane = compact::Viewport::new(self.width);
        let mut scene = draw(Self::new(pane.width, self.height));
        for command in &mut scene.commands {
            command.x += pane.left;
            command.right += pane.left;
        }
        scene
    }
    fn scene_body(self, p: Palette, selected: bool, empty: bool, card: Option<&AppCard>) -> Scene {
        self.scene_rows(p, selected, empty, card, None)
    }
    /// `rows` replaces the single fixture row in the multi-row library proof.
    fn scene_rows(
        self,
        p: Palette,
        selected: bool,
        empty: bool,
        card: Option<&AppCard>,
        rows: Option<(&[library_screen::RowText], f32)>,
    ) -> Scene {
        let mut s = Scene::new();
        if self.width < 220.0 || self.height < 224.0 {
            return s;
        }
        let left = self.split.unwrap_or(self.width);
        s.mark(p.primary, 18.0, 20.0, 20.0);
        s.label(
            "Obtainium",
            p.ink,
            Bounds(51.0, 4.0, self.width - 140.0, 53.0),
            23.0,
        );
        // Search, refresh, and settings marks match the first-build top bar.
        let rx = self.width - 89.0;
        s.ellipse(p.quiet, Bounds(rx - 6.0, 21.0, rx + 5.0, 32.0), 1.7);
        s.line(p.quiet, Bounds(rx + 3.0, 30.0, rx + 9.0, 36.0), 1.7);
        s.refresh(p.quiet, self.width - 49.0, 29.0, 7.0);
        let gx = self.width - 12.0;
        s.ellipse(p.quiet, Bounds(gx - 2.8, 26.2, gx + 2.8, 31.8), 1.5);
        let mut prior = None;
        for point in 0..=32 {
            let angle = std::f32::consts::TAU * (point as f32 - 0.5) / 32.0;
            let r = if point % 4 < 2 { 8.2 } else { 6.2 };
            let current = (gx + r * angle.cos(), 29.0 + r * angle.sin());
            if let Some((x, y)) = prior {
                s.line(p.quiet, Bounds(x, y, current.0, current.1), 1.4);
            }
            prior = Some(current);
        }
        s.label("Apps", p.ink, Bounds(16.0, 65.0, left - 16.0, 107.0), 24.0);
        s.fill(p.selected, Bounds(16.0, 113.0, 88.0, 147.0), 17.0);
        s.line(p.quiet, Bounds(29.0, 130.0, 33.0, 134.0), 1.5);
        s.line(p.quiet, Bounds(33.0, 134.0, 41.0, 126.0), 1.5);
        s.label("All", p.quiet, Bounds(53.0, 113.0, 85.0, 147.0), 13.0);
        s.outline(p.rule, Bounds(96.0, 113.0, 189.0, 147.0), 17.0);
        s.label("Updates", p.quiet, Bounds(113.0, 113.0, 184.0, 147.0), 13.0);
        if empty {
            let mid = left / 2.0;
            let py = self.height * 0.56;
            for i in 0..3 {
                for j in 0..3 {
                    let x = mid - 19.0 + i as f32 * 13.0;
                    let y = py + j as f32 * 13.0;
                    s.rectangle(p.ink, Bounds(x, y, x + 9.0, y + 9.0));
                }
            }
            s.centered(
                "No apps",
                p.ink,
                Bounds(0.0, py + 49.0, left, py + 93.0),
                23.0,
            );
        } else if let Some((rows, scroll)) = rows {
            s.push(9, 0, Bounds(0.0, LIST_TOP, left, self.height), 0.0);
            for (position, row) in rows.iter().enumerate() {
                let down = position as f32 * library_screen::ROW_PITCH - scroll;
                match row.header {
                    Some(collapsed) => self.row_heading(&mut s, p, down, &row.name, collapsed),
                    None => {
                        self.row_card(&mut s, p, down, row.selected, [&row.name, &row.latest]);
                    }
                }
                if row.focused {
                    let Bounds(_, top, _, bottom) = self.row_bounds(down);
                    s.outline(p.primary, Bounds(14.0, top, left - 14.0, bottom), 23.0);
                }
            }
            s.push(10, 0, Bounds(0.0, LIST_TOP, left, self.height), 0.0);
        } else {
            self.row_card(
                &mut s,
                p,
                0.0,
                selected,
                [
                    card.map_or("powertoys", |row| &row.name),
                    card.map_or("Latest: v0.103.3551", |row| &row.latest),
                ],
            );
        }
        let fab_y = self.height - 59.0;
        s.fill(
            p.fab,
            Bounds(left - 112.0, fab_y, left - 16.0, fab_y + 54.0),
            20.0,
        );
        s.icon_plus(p.on_fab, left - 85.0, fab_y + 27.0);
        s.label(
            "Add",
            p.on_fab,
            Bounds(left - 65.0, fab_y, left - 21.0, fab_y + 54.0),
            14.0,
        );
        if let Some(split) = self.split {
            s.line(p.rule, Bounds(split, 57.0, split, self.height), 1.0);
            let x = split + 24.0;
            let end = self.width - 4.0;
            if !selected {
                if empty {
                    let mid = (split + self.width) * 0.5;
                    let py = self.height * 0.51;
                    s.ellipse(
                        p.ink,
                        Bounds(mid - 12.0, py - 21.0, mid + 12.0, py + 3.0),
                        4.0,
                    );
                    s.outline(
                        p.ink,
                        Bounds(mid - 25.0, py + 4.0, mid + 25.0, py + 25.0),
                        7.0,
                    );
                    s.centered(
                        "Select an app to see details",
                        p.quiet,
                        Bounds(split + 12.0, py + 40.0, end, py + 89.0),
                        23.0,
                    );
                } else {
                    s.label(
                        "Select an app to see details",
                        p.quiet,
                        Bounds(x + 20.0, 280.0, end, 328.0),
                        22.0,
                    );
                }
                return s;
            }
            s.fill(p.field, Bounds(x, 81.0, x + 64.0, 145.0), 13.0);
            s.mark(p.mark, x + 16.0, 100.0, 30.0);
            s.label(
                card.map_or("powertoys", |row| &row.name),
                p.ink,
                Bounds(x + 81.0, 82.0, end - 42.0, 116.0),
                29.0,
            );
            s.label(
                card.map_or("GitHub", |row| row.source),
                p.quiet,
                Bounds(x + 81.0, 117.0, end - 42.0, 139.0),
                14.0,
            );
            for y in [94.0, 101.0, 108.0] {
                s.fill(p.quiet, Bounds(end - 22.0, y, end - 19.0, y + 3.0), 1.5);
            }
            s.fill(p.card, Bounds(x, 167.0, end, 277.0), 24.0);
            for (i, line) in [
                card.map_or("Latest: v0.103.3551", |row| &row.latest),
                card.map_or("Recorded version: Not recorded", |row| &row.recorded),
                card.map_or("Release date: Dec 22, 2026", |row| &row.release_date),
            ]
            .iter()
            .enumerate()
            {
                let top = 178.0 + i as f32 * 28.0;
                s.label(
                    line,
                    p.ink,
                    Bounds(x + 16.0, top, end - 14.0, top + 30.0),
                    14.0,
                );
            }
            if let Some(card) = card {
                checked::action(&mut s, p, x, card);
            } else {
                s.fill(p.primary, Bounds(x, 291.0, x + 203.0, 332.0), 21.0);
                s.line(p.on_primary, Bounds(x + 25.0, 304.0, x + 25.0, 317.0), 1.8);
                s.line(p.on_primary, Bounds(x + 20.0, 313.0, x + 25.0, 318.0), 1.7);
                s.line(p.on_primary, Bounds(x + 25.0, 318.0, x + 30.0, 313.0), 1.7);
                s.label(
                    "Download package",
                    p.on_primary,
                    Bounds(x + 42.0, 291.0, x + 197.0, 332.0),
                    14.0,
                );
            }
            s.outline(p.outline, Bounds(x + 211.0, 291.0, x + 331.0, 332.0), 21.0);
            s.refresh(p.primary, x + 235.0, 311.0, 5.3);
            s.label(
                "Refresh",
                p.primary,
                Bounds(x + 253.0, 291.0, x + 327.0, 332.0),
                14.0,
            );
            s.external(p.primary, x + 354.0, 305.0);
            s.label(
                "Open release page",
                p.primary,
                Bounds(x + 377.0, 291.0, end - 9.0, 332.0),
                14.0,
            );
            s.fill(p.card, Bounds(x, 351.0, end, self.height - 8.0), 24.0);
            s.label(
                "Release notes",
                p.ink,
                Bounds(x + 16.0, 364.0, end - 12.0, 394.0),
                15.0,
            );
            s.label(
                card.map_or(
                    "Example release details from the first Windows preview.",
                    |row| &row.notes,
                ),
                p.quiet,
                Bounds(x + 16.0, 400.0, end - 12.0, 427.0),
                14.0,
            );
            if let Some(card) = card {
                checked::packages(&mut s, p, x, end, self.height, card);
            } else {
                s.label(
                    "Installer packages",
                    p.ink,
                    Bounds(x + 16.0, 430.0, end - 12.0, 463.0),
                    22.0,
                );
                let start = x + 16.0;
                let last = end - 16.0;
                let one = start + (last - start) * 0.33;
                let two = start + (last - start) * 0.73;
                let top = 467.0;
                for yy in [top, top + 38.0, top + 89.0, top + 140.0] {
                    s.line(p.outline, Bounds(start, yy, last, yy), 1.0);
                }
                for xx in [start, one, two, last] {
                    s.line(p.outline, Bounds(xx, top, xx, top + 140.0), 1.0);
                }
                let columns = [
                    ("Description", start + 14.0, one),
                    ("Filename", one + 14.0, two),
                    ("Architecture", two + 14.0, last),
                ];
                for (heading, a, b) in columns {
                    s.label(heading, p.ink, Bounds(a, top, b - 4.0, top + 38.0), 13.0);
                }
                for (i, arch) in ["x64", "ARM64"].iter().enumerate() {
                    let a = top + 38.0 + i as f32 * 51.0;
                    s.label(
                        &format!("Per user - {arch}"),
                        p.ink,
                        Bounds(start + 14.0, a, one - 4.0, a + 51.0),
                        13.0,
                    );
                    s.label(
                        "PowerToysUserSetup-0.103.3551-",
                        p.primary,
                        Bounds(one + 14.0, a + 6.0, two - 4.0, a + 25.0),
                        13.0,
                    );
                    s.label(
                        &format!("{}.exe", arch.to_ascii_lowercase()),
                        p.primary,
                        Bounds(one + 14.0, a + 25.0, two - 4.0, a + 44.0),
                        13.0,
                    );
                    s.label(
                        arch,
                        p.quiet,
                        Bounds(two + 14.0, a, last - 4.0, a + 51.0),
                        13.0,
                    );
                }
            }
        }
        // A one-pixel separator keeps the chrome in the reference positions.
        s.rectangle(p.surface, Bounds(0.0, 0.0, self.width, 1.0));
        s
    }
}

struct State {
    library: Option<library_screen::Screen>,
    painter: Cell<*mut c_void>,
    theme: ThemeChoice,
    system: Cell<Brightness>,
    selected: Cell<bool>,
    close_requested: Cell<bool>,
    compact_scroll: Cell<f32>,
    add: Option<add_dialog::Overlay>,
    card: Option<AppCard>,
    frame: Cell<Option<i32>>,
}
impl Drop for State {
    fn drop(&mut self) {
        if !self.painter.get().is_null() {
            unsafe {
                material_drop(self.painter.get());
            }
        }
    }
}
// Declared after State so unwind always destroys the HWND before freeing its
// associated Rust state, including an assertion failure during the fixture.
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let raw = unsafe { &*(lp as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(window, GWLP_USERDATA, raw.lpCreateParams as isize);
                DefWindowProcW(window, msg, wp, lp)
            }
        }
        WM_DESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if unsafe { ptr.as_ref() }.is_some_and(|state| state.library.is_some()) {
                library_screen::a11y::provide(window, None);
            }
            0
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            DefWindowProcW(window, msg, wp, lp)
        },
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let mut rc = RECT::default();
            unsafe {
                BeginPaint(window, &mut paint);
                GetClientRect(window, &mut rc);
            }
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut State;
            if !ptr.is_null() && rc.right > 0 && rc.bottom > 0 {
                let state = unsafe { &*ptr };
                if !state.painter.get().is_null() {
                    let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32;
                    let layout =
                        Layout::new(rc.right as f32 * 96.0 / dpi, rc.bottom as f32 * 96.0 / dpi);
                    let brightness = state.theme.effective(state.system.get());
                    let palette = brightness.palette();
                    let mut scene = if let Some(library) = &state.library {
                        library.scene(layout, palette)
                    } else if state.add.is_some() {
                        layout.scene_fixture(palette, false, true)
                    } else if layout.split.is_none() && state.selected.get() && state.card.is_none()
                    {
                        compact::detail(layout, palette, state.compact_scroll.get(), None)
                    } else if let Some(card) = state.card.as_ref() {
                        layout.scene_with_card(
                            palette,
                            layout.split.is_some() && state.selected.get(),
                            false,
                            Some(card),
                        )
                    } else {
                        layout.scene(palette, state.selected.get())
                    };
                    if let Some(add) = &state.add {
                        add.paint(&mut scene, layout, palette);
                    }
                    let painted = unsafe {
                        material_paint(
                            state.painter.get(),
                            rc.right as u32,
                            rc.bottom as u32,
                            dpi,
                            palette.surface,
                            scene.commands.as_ptr(),
                            scene.commands.len() as u32,
                        )
                    };
                    // A failed frame stays recorded so a later good one cannot hide it.
                    if state.frame.get().is_none_or(|earlier| earlier >= 0) {
                        state.frame.set(Some(painted));
                    }
                }
            }
            unsafe {
                EndPaint(window, &paint);
            }
            if let Some(library) =
                unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() }
                    .and_then(|state| state.library.as_ref())
            {
                library.painted(window);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *mut State;
            let mut rc = RECT::default();
            if !ptr.is_null() && unsafe { GetClientRect(window, &mut rc) } != 0 {
                let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32;
                let x = (lp as u16 as i16) as f32 * 96.0 / dpi;
                let y = ((lp >> 16) as u16 as i16) as f32 * 96.0 / dpi;
                let layout =
                    Layout::new(rc.right as f32 * 96.0 / dpi, rc.bottom as f32 * 96.0 / dpi);
                let state = unsafe { &*ptr };
                if let Some(library) = state.library.as_ref() {
                    if library.click(x, y) {
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 0);
                        }
                    }
                } else if let Some(add) = state.add.as_ref() {
                    add.click(window, layout, x, y);
                } else if layout.split.is_none() && state.selected.get() {
                    if compact::back_hit(layout, x, y) {
                        state.selected.set(false);
                        state.compact_scroll.set(0.0);
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 0);
                        }
                    }
                } else if layout.row.contains(x, y) {
                    state.selected.set(true);
                    state.compact_scroll.set(0.0);
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                }
            }
            0
        }
        WM_MOUSEWHEEL | WM_KEYDOWN
            if unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() }
                .is_some_and(|state| state.library.is_some()) =>
        {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            let mut rc = RECT::default();
            if let Some(library) = unsafe { ptr.as_ref() }.and_then(|state| state.library.as_ref())
                && unsafe { GetClientRect(window, &mut rc) } != 0
            {
                let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32;
                let layout =
                    Layout::new(rc.right as f32 * 96.0 / dpi, rc.bottom as f32 * 96.0 / dpi);
                let changed = if msg == WM_MOUSEWHEEL {
                    let notches = ((wp >> 16) as u16 as i16) as f32 / 120.0;
                    library.wheel(layout, -notches * 72.0)
                } else {
                    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
                    library.key(layout, wp as u16, shift)
                };
                if changed {
                    unsafe {
                        InvalidateRect(window, std::ptr::null(), 0);
                    }
                    return 0;
                }
            }
            unsafe { DefWindowProcW(window, msg, wp, lp) }
        }
        WM_MOUSEWHEEL | WM_KEYDOWN => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            let mut rc = RECT::default();
            if let Some(state) = unsafe { ptr.as_ref() }
                && state.selected.get()
                && state.add.is_none()
                && unsafe { GetClientRect(window, &mut rc) } != 0
            {
                let dpi = unsafe { GetDpiForWindow(window) }.max(96) as f32;
                let layout =
                    Layout::new(rc.right as f32 * 96.0 / dpi, rc.bottom as f32 * 96.0 / dpi);
                if layout.split.is_none() {
                    let max = compact::max_scroll(layout);
                    let pos = state.compact_scroll.get();
                    let next = if msg == WM_MOUSEWHEEL {
                        Some(pos - ((wp >> 16) as u16 as i16) as f32 / 120.0 * 72.0)
                    } else {
                        match wp as u16 {
                            VK_BACK | VK_ESCAPE => {
                                state.selected.set(false);
                                Some(0.0)
                            }
                            VK_UP => Some(pos - 24.0),
                            VK_DOWN => Some(pos + 24.0),
                            VK_PRIOR => Some(pos - (layout.height - 80.0).max(24.0)),
                            VK_NEXT => Some(pos + (layout.height - 80.0).max(24.0)),
                            VK_HOME => Some(0.0),
                            VK_END => Some(max),
                            _ => None,
                        }
                    };
                    if let Some(next) = next {
                        state.compact_scroll.set(next.clamp(0.0, max));
                        unsafe {
                            InvalidateRect(window, std::ptr::null(), 0);
                        }
                        return 0;
                    }
                }
            }
            unsafe { DefWindowProcW(window, msg, wp, lp) }
        }
        WM_GETOBJECT => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if unsafe { ptr.as_ref() }.is_some_and(|state| state.library.is_some()) {
                let answer = library_screen::a11y::provide(window, Some((wp, lp)));
                if answer != 0 {
                    return answer;
                }
            }
            unsafe { DefWindowProcW(window, msg, wp, lp) }
        }
        library_screen::a11y::SIGNAL | library_screen::PRESET_SIGNAL => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            let Some(library) = unsafe { ptr.as_ref() }.and_then(|state| state.library.as_ref())
            else {
                return 0;
            };
            if msg == library_screen::PRESET_SIGNAL {
                library.preset(window, wp);
            } else {
                library_screen::a11y::handle(window, library, lp);
            }
            1
        }
        library_screen::ANNOUNCE_SIGNAL => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if let Some(library) = unsafe { ptr.as_ref() }.and_then(|state| state.library.as_ref())
            {
                library.announce(window);
            }
            0
        }
        library_screen::REPLY_SIGNAL => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if let Some(library) = unsafe { ptr.as_ref() }.and_then(|state| state.library.as_ref())
            {
                library.deliver(wp);
                unsafe {
                    InvalidateRect(window, std::ptr::null(), 0);
                }
            }
            0
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if let Some(add) = unsafe { ptr.as_ref() }.and_then(|state| state.add.as_ref())
                && let Some(brush) = add.edit_color(wp, lp)
            {
                return brush;
            }
            unsafe { DefWindowProcW(window, msg, wp, lp) }
        }
        WM_CLOSE => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if let Some(state) = unsafe { ptr.as_ref() } {
                // Leave destruction to the owner so the theme watcher detaches
                // before the HWND goes away, even if the user closes the QA window.
                state.close_requested.set(true);
            }
            0
        }
        WM_SIZE => {
            let ptr = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
            if let Some(add) = unsafe { ptr.as_ref() }.and_then(|state| state.add.as_ref()) {
                add.position_edit(window);
            }
            unsafe {
                InvalidateRect(window, std::ptr::null(), 0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(window, msg, wp, lp) },
    }
}

#[test]
fn material_slice_theme_policy_and_breakpoint_are_exact() {
    for (mode, system, want) in [
        (ThemeChoice::Light, Brightness::Dark, Brightness::Light),
        (ThemeChoice::Dark, Brightness::Light, Brightness::Dark),
        (ThemeChoice::System, Brightness::Light, Brightness::Light),
        (ThemeChoice::System, Brightness::Dark, Brightness::Dark),
    ] {
        assert_eq!(mode.effective(system), want);
    }
    let narrow = Layout::new(839.0, 675.0);
    assert!(narrow.split.is_none());
    let wide = Layout::new(1251.0, 675.0);
    assert_eq!(wide.split, Some(509.0));
    assert!(wide.row.contains(30.0, 190.0));
    assert!(!wide.row.contains(600.0, 190.0));
    let light = wide.scene(Brightness::Light.palette(), true);
    let dark = wide.scene(Brightness::Dark.palette(), true);
    assert_eq!(light.held, dark.held);
    for (l, d) in light.commands.iter().zip(&dark.commands) {
        assert_eq!(
            (l.shape, l.x, l.y, l.right, l.bottom, l.measure),
            (d.shape, d.x, d.y, d.right, d.bottom, d.measure)
        );
    }
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_draws_native_apps_and_detail() {
    run_fixture(Scenario::Wide);
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_draws_and_edits_add_overlay() {
    run_fixture(Scenario::Add);
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_draws_compact_apps_detail_and_back() {
    run_fixture(Scenario::Compact);
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_draws_checked_card() {
    run_fixture(Scenario::Checked(true));
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_draws_held_card() {
    run_fixture(Scenario::Checked(false));
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_multi_row_rejects_stale_hits_and_replies() {
    run_fixture(Scenario::Library);
}

#[test]
#[ignore = "requires a pinned Montserrat font path and a disposable visual desktop"]
fn material_slice_multi_row_exposes_ui_automation() {
    run_fixture(Scenario::Automation);
}

#[derive(Clone, Copy)]
enum Scenario {
    Wide,
    Checked(bool),
    Add,
    Compact,
    Library,
    Automation,
}

fn run_fixture(scenario: Scenario) {
    let add_dialog = matches!(scenario, Scenario::Add);
    let compact = matches!(scenario, Scenario::Compact);
    let font = std::env::var_os("OBTAINIUM_QA_MATERIAL_FONT").expect("pinned font path required");
    let font: Vec<u16> = font.encode_wide().chain([0]).collect();
    let theme = match std::env::var("OBTAINIUM_QA_MATERIAL_THEME").as_deref() {
        Ok("dark") => ThemeChoice::Dark,
        Ok("system") => ThemeChoice::System,
        _ => ThemeChoice::Light,
    };
    let injected = match std::env::var("OBTAINIUM_QA_MATERIAL_SYSTEM").as_deref() {
        Ok("dark") => Some(Brightness::Dark),
        Ok("light") => Some(Brightness::Light),
        _ => None,
    };
    let card = match scenario {
        Scenario::Checked(licensed) => Some(checked::sample(licensed)),
        _ => None,
    };
    let state = Box::new(State {
        library: matches!(scenario, Scenario::Library | Scenario::Automation)
            .then(library_screen::Screen::new),
        painter: Cell::new(null_mut()),
        theme,
        system: Cell::new(injected.unwrap_or(Brightness::Light)),
        selected: Cell::new(false),
        close_requested: Cell::new(false),
        compact_scroll: Cell::new(0.0),
        add: add_dialog.then(|| {
            add_dialog::Overlay::new(
                &font,
                theme.effective(injected.unwrap_or(Brightness::Light)),
            )
        }),
        frame: Cell::new(None),
        card,
    });
    let (class, title, width, height) = match scenario {
        Scenario::Wide => (
            "ObtainiumMaterialAppsDetailQA",
            "Obtainium Material Apps and detail QA",
            1251,
            675,
        ),
        Scenario::Checked(_) => (
            "ObtainiumMaterialCheckedQA",
            "Obtainium Material checked card QA",
            1251,
            675,
        ),
        Scenario::Add => (
            "ObtainiumMaterialAddQA",
            "Obtainium Material Add QA",
            1251,
            675,
        ),
        Scenario::Library | Scenario::Automation => (
            "ObtainiumMaterialLibraryQA",
            "Obtainium Material multi-row QA",
            1251,
            675,
        ),
        Scenario::Compact => (
            "ObtainiumMaterialCompactQA",
            "Obtainium Material compact QA",
            432,
            672,
        ),
    };
    let class = wide(class);
    let title = wide(title);
    let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
    let window = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&wc), 0);
        let dpi = GetDpiForSystem().max(96);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: (width as f32 * dpi as f32 / 96.0).round() as i32,
            bottom: (height as f32 * dpi as f32 / 96.0).round() as i32,
        };
        assert_ne!(AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi), 0);
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style,
            22,
            40,
            rect.right - rect.left,
            rect.bottom - rect.top,
            null_mut(),
            null_mut(),
            instance,
            (&raw const *state).cast(),
        )
    };
    assert!(!window.is_null());
    let _window_guard = Window(window);
    assert!(
        !(add_dialog && theme == ThemeChoice::System),
        "the Add proof only tests explicit Light and Dark"
    );
    if let Some(add) = &state.add {
        add.install(window);
    }
    // When System is selected without an injection, the fixture fails on a
    // missing OS input instead of silently presenting the Light palette.
    let watch = if theme == ThemeChoice::System && injected.is_none() {
        let watch =
            system_theme::ThemeWatch::attach(window).expect("System theme observer startup");
        let brightness = watch.read().expect("initial System theme");
        state.system.set(brightness);
        eprintln!("Material fixture read {brightness:?} from UISettings");
        Some(watch)
    } else {
        None
    };
    let mut painter = null_mut();
    let hr = unsafe { material_make(window, font.as_ptr(), (font.len() * 2) as u32, &mut painter) };
    state.painter.set(painter);
    assert!(hr >= 0, "Direct2D/DirectWrite startup HRESULT {hr:#010x}");
    unsafe {
        ShowWindow(window, SW_SHOW);
        UpdateWindow(window);
    }
    assert_eq!(state.frame.get(), Some(0));
    let click = |x: i32, y: i32| unsafe {
        let dpi = GetDpiForWindow(window).max(96) as f32;
        let x = (x as f32 * dpi / 96.0).round() as isize;
        let y = (y as f32 * dpi / 96.0).round() as isize;
        SendMessageW(window, WM_LBUTTONDOWN, 0, y << 16 | x);
        UpdateWindow(window);
    };
    if matches!(scenario, Scenario::Automation) {
        library_screen::automate(window);
        assert_eq!(state.frame.get(), Some(0));
    } else if let Some(library) = &state.library {
        library_screen::exercise(window, library, &click);
        assert_eq!(state.frame.get(), Some(0));
    } else if let Some(add) = &state.add {
        add.exercise(window);
        assert_eq!(state.frame.get(), Some(0));
    } else {
        click(78, 188);
        assert!(state.selected.get());
        assert_eq!(state.frame.get(), Some(0));
        if compact {
            unsafe {
                SendMessageW(window, WM_MOUSEWHEEL, ((-120i16 as u16) as usize) << 16, 0);
                UpdateWindow(window);
            }
            assert!(state.compact_scroll.get() > 0.0);
            assert_eq!(state.frame.get(), Some(0));
            click(23, 30);
            assert!(!state.selected.get());
            click(78, 188);
            unsafe {
                SendMessageW(window, WM_KEYDOWN, VK_ESCAPE as usize, 1);
                UpdateWindow(window);
            }
            assert!(!state.selected.get());
            assert_eq!(state.compact_scroll.get(), 0.0);
            match std::env::var("OBTAINIUM_QA_MATERIAL_COMPACT_VIEW").as_deref() {
                Ok("apps") => {}
                Ok("scrolled") => {
                    click(78, 188);
                    unsafe {
                        SendMessageW(window, WM_KEYDOWN, VK_END as usize, 1);
                        UpdateWindow(window);
                    }
                }
                _ => click(78, 188),
            }
            assert_eq!(state.frame.get(), Some(0));
        }
    }
    if std::env::var_os("OBTAINIUM_QA_SHOW_MATERIAL").is_some() {
        // Let the visible message loop paint the settled fixture state after
        // the synchronous assertions, rather than capturing an older frame.
        unsafe {
            InvalidateRect(window, std::ptr::null(), 0);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut message = MSG::default();
        while Instant::now() < deadline && !state.close_requested.get() {
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if message.hwnd == window && message.message == system_theme::THEME_SIGNAL {
                    if let Some(watch) = &watch {
                        let next = watch.read().expect("updated System theme");
                        if state.system.replace(next) != next {
                            unsafe {
                                InvalidateRect(window, std::ptr::null(), 0);
                            }
                        }
                    }
                    continue;
                }
                if let Some(add) = &state.add
                    && add.route_edit_key(window, &message)
                {
                    continue;
                }
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}
