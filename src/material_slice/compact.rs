//! Geometry of the one-pane QA route. The pinned upstream home constrains
//! the single-pane content to 720 and switches to two panes at 840. This
//! module has no window, environment, file or app-state effects.
use super::Bounds;

pub(super) const BREAKPOINT: f32 = 840.0;
pub(super) const CONTENT_LIMIT: f32 = 720.0;
pub(super) const TOP_BAR: f32 = 56.0;

#[derive(Clone, Copy)]
pub(super) struct Viewport {
    pub(super) left: f32,
    pub(super) width: f32,
}
impl Viewport {
    pub(super) fn new(width: f32) -> Self {
        let inner = width.clamp(0.0, CONTENT_LIMIT);
        Self {
            left: (width - inner) * 0.5,
            width: inner,
        }
    }
    pub(super) fn row(self) -> Bounds {
        Bounds(
            self.left + 14.0,
            159.0,
            self.left + self.width - 14.0,
            223.0,
        )
    }
}

#[test]
fn compact_viewport_centers_the_pinned_single_pane() {
    let viewport = Viewport::new(839.0);
    assert_eq!(viewport.width, 720.0);
    assert_eq!(viewport.left, 59.5);
    assert!(!viewport.row().contains(60.0, 192.0));
    assert!(viewport.row().contains(84.0, 192.0));
    assert_eq!(Viewport::new(420.0).left, 0.0);
    assert_eq!(BREAKPOINT, 840.0);
    assert_eq!(TOP_BAR, 56.0);
}

use super::{Layout, MaterialPalette, Palette, Scene, checked};
use obtainium_windows::material_view::AppCard;

const GUTTER: f32 = 16.0;
const MIN_WIDTH: f32 = 286.0;
const MIN_HEIGHT: f32 = 190.0;

#[derive(Clone, Copy)]
struct DetailGeometry {
    pane: Viewport,
    height: f32,
    notes_y: f32,
    wrap_actions: bool,
}
impl DetailGeometry {
    fn new(layout: Layout) -> Option<Self> {
        if layout.split.is_some() || layout.width < MIN_WIDTH || layout.height < MIN_HEIGHT {
            return None;
        }
        let pane = Viewport::new(layout.width);
        let wrap_actions = pane.width < 540.0;
        let notes_y = if wrap_actions { 396.0 } else { 347.0 };
        Some(Self {
            pane,
            height: layout.height,
            notes_y,
            wrap_actions,
        })
    }
    /// Unscrolled origins of Refresh and of the release-page link.
    fn actions(self) -> (f32, f32, f32, f32) {
        let first = self.pane.left + GUTTER;
        let start = 282.0;
        if !self.wrap_actions {
            (first + 204.0, start, first + 334.0, start)
        } else if self.pane.width >= 355.0 {
            (first + 204.0, start, first, start + 49.0)
        } else {
            (first, start + 49.0, first + 115.0, start + 49.0)
        }
    }
    fn max_scroll(self) -> f32 {
        (self.notes_y + 338.0 - self.height).max(0.0)
    }
}

pub(super) fn max_scroll(layout: Layout) -> f32 {
    DetailGeometry::new(layout).map_or(0.0, DetailGeometry::max_scroll)
}

pub(super) fn back_hit(layout: Layout, x: f32, y: f32) -> bool {
    let pane = Viewport::new(layout.width);
    Bounds(pane.left + 7.0, 6.0, pane.left + 52.0, TOP_BAR - 6.0).contains(x, y)
}

/// The visible part of the scrolled Refresh button, below the Back bar.
pub(super) fn refresh_bounds(layout: Layout, scroll: f32) -> Option<Bounds> {
    let g = DetailGeometry::new(layout)?;
    let (x, y, _, _) = g.actions();
    let top = y - scroll.clamp(0.0, g.max_scroll());
    let bottom = (top + 41.0).min(layout.height);
    let top = top.max(TOP_BAR);
    (top < bottom).then_some(Bounds(x, top, x + 110.0, bottom))
}

/// Without a card this draws the pinned first-preview sample.
pub(super) fn detail(layout: Layout, p: Palette, scroll: f32, card: Option<&AppCard>) -> Scene {
    let mut s = Scene::new();
    let Some(g) = DetailGeometry::new(layout) else {
        return s;
    };
    let pane = g.pane;
    let first = pane.left + GUTTER;
    let last = pane.left + pane.width - GUTTER;
    let scroll = scroll.clamp(0.0, g.max_scroll());
    let b = |x, top: f32, right, bottom: f32| Bounds(x, top - scroll, right, bottom - scroll);
    let clip = Bounds(pane.left, TOP_BAR, pane.left + pane.width, layout.height);
    s.push(9, 0, clip, 0.0);
    s.fill(p.field, b(first, 78.0, first + 58.0, 136.0), 13.0);
    s.mark(p.mark, first + 15.0, 93.0 - scroll, 29.0);
    let name = card.map_or("powertoys", |card| &card.name);
    s.label(name, p.ink, b(first + 73.0, 80.0, last, 114.0), 27.0);
    let source = card.map_or("GitHub", |card| card.source);
    s.label(source, p.quiet, b(first + 73.0, 112.0, last, 135.0), 14.0);
    s.fill(p.card, b(first, 154.0, last, 264.0), 22.0);
    for (i, line) in [
        card.map_or("Latest: v0.103.3551", |card| &card.latest),
        card.map_or("Recorded version: Not recorded", |card| &card.recorded),
        card.map_or("Release date: Dec 22, 2026", |card| &card.release_date),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 164.0 + 27.0 * i as f32;
        s.label(line, p.ink, b(first + 15.0, y, last - 12.0, y + 31.0), 14.0);
    }
    let start = 282.0;
    if let Some(card) = card {
        let (label, paint, ink) = checked::action_style(p, card);
        let bounds = b(first, start, first + 195.0, start + 41.0);
        s.fill(paint, bounds, 21.0);
        s.centered(label, ink, bounds, 13.0);
    } else {
        let download = b(first, start, first + 195.0, start + 41.0);
        s.fill(p.primary, download, 21.0);
        s.line(
            p.on_primary,
            b(first + 23.0, start + 13.0, first + 23.0, start + 26.0),
            1.7,
        );
        s.line(
            p.on_primary,
            b(first + 18.0, start + 21.0, first + 23.0, start + 26.0),
            1.7,
        );
        s.line(
            p.on_primary,
            b(first + 23.0, start + 26.0, first + 28.0, start + 21.0),
            1.7,
        );
        s.label(
            "Download package",
            p.on_primary,
            b(first + 39.0, start, first + 191.0, start + 41.0),
            13.0,
        );
    }
    let (rx, ry, ex, ey) = g.actions();
    s.outline(p.outline, b(rx, ry, rx + 110.0, ry + 41.0), 21.0);
    s.refresh(p.primary, rx + 23.0, ry + 20.0 - scroll, 5.5);
    s.label(
        "Refresh",
        p.primary,
        b(rx + 39.0, ry, rx + 104.0, ry + 41.0),
        13.0,
    );
    s.external(p.primary, ex + 10.0, ey + 15.0 - scroll);
    s.label(
        "Open release page",
        p.primary,
        b(ex + 32.0, ey, last, ey + 41.0),
        if pane.width < 330.0 { 11.0 } else { 13.0 },
    );
    let n = g.notes_y;
    let tx = first + 15.0;
    s.fill(p.card, b(first, n, last, n + 310.0), 22.0);
    s.label(
        "Release notes",
        p.ink,
        b(tx, n + 12.0, last - 12.0, n + 48.0),
        17.0,
    );
    if let Some(card) = card {
        packages(&mut s, p, card, b, [tx, last - 15.0], n);
    } else {
        s.label(
            "Example release details from the first Windows preview.",
            p.quiet,
            b(tx, n + 51.0, last - 12.0, n + 75.0),
            if pane.width < 416.0 { 11.0 } else { 13.0 },
        );
        s.label(
            "Installer packages",
            p.ink,
            b(tx, n + 80.0, last - 12.0, n + 113.0),
            21.0,
        );
        for (index, (arch, name)) in [
            ("Per user · x64", "PowerToysUserSetup-0.103.3551-x64.exe"),
            (
                "Per user · ARM64",
                "PowerToysUserSetup-0.103.3551-arm64.exe",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = n + 121.0 + 82.0 * index as f32;
            s.line(p.rule, b(tx, y, last - 15.0, y), 1.0);
            s.label(arch, p.ink, b(tx, y + 8.0, last - 15.0, y + 31.0), 14.0);
            s.label(
                name,
                p.primary,
                b(tx, y + 32.0, last - 15.0, y + 57.0),
                if pane.width < 355.0 { 10.0 } else { 12.0 },
            );
        }
    }
    s.push(10, 0, clip, 0.0);
    let max = g.max_scroll();
    if max > 0.0 {
        let track = layout.height - TOP_BAR - 14.0;
        let handle = (track * track / (track + max)).max(24.0);
        let y = TOP_BAR + 7.0 + (track - handle) * scroll / max;
        let right = pane.left + pane.width - 4.0;
        s.fill(p.outline, Bounds(right - 3.0, y, right, y + handle), 1.5);
    }
    let x = pane.left + 26.0;
    s.rectangle(
        p.surface,
        Bounds(pane.left, 0.0, pane.left + pane.width, TOP_BAR),
    );
    s.line(p.ink, Bounds(x + 11.0, 29.0, x - 7.0, 29.0), 1.8);
    s.line(p.ink, Bounds(x - 7.0, 29.0, x + 0.5, 21.5), 1.8);
    s.line(p.ink, Bounds(x - 7.0, 29.0, x + 0.5, 36.5), 1.8);
    s.label(
        name,
        p.ink,
        Bounds(pane.left + 56.0, 4.0, last - 28.0, 53.0),
        22.0,
    );
    for y in [20.0, 27.0, 34.0] {
        s.fill(p.quiet, Bounds(last - 5.0, y, last - 2.0, y + 3.0), 1.5);
    }
    s
}

fn packages(
    s: &mut Scene,
    p: Palette,
    card: &AppCard,
    b: impl Fn(f32, f32, f32, f32) -> Bounds,
    [left, right]: [f32; 2],
    n: f32,
) {
    s.label(
        &card.notes,
        p.quiet,
        b(left, n + 50.0, right, n + 96.0),
        13.0,
    );
    if card.packages.is_empty() {
        return;
    }
    s.label(
        "Installer packages",
        p.ink,
        b(left, n + 98.0, right, n + 128.0),
        19.0,
    );
    for (index, package) in card.packages.iter().enumerate() {
        let y = n + 134.0 + 72.0 * index as f32;
        s.line(p.rule, b(left, y, right, y), 1.0);
        let heading = format!("{} · {}", package.architecture, package.assessment);
        s.label(&heading, p.ink, b(left, y + 6.0, right, y + 29.0), 13.0);
        s.label(
            &package.filename,
            p.primary,
            b(left, y + 30.0, right, y + 68.0),
            11.0,
        );
    }
    if card.more_packages > 0 {
        let more = format!("{} more", card.more_packages);
        s.label(&more, p.quiet, b(left, n + 280.0, right, n + 305.0), 12.0);
    }
}

#[test]
fn compact_detail_bounds_scroll_and_pins_the_back_bar() {
    let compact = Layout::new(432.0, 672.0);
    let wide = Layout::new(840.0, 672.0);
    assert!(max_scroll(compact) > 0.0);
    assert_eq!(max_scroll(wide), 0.0);
    assert!(back_hit(compact, 22.0, 31.0));
    assert!(!back_hit(compact, 22.0, 81.0));
    let palette = super::Brightness::Dark.palette();
    let top = detail(compact, palette, 0.0, None);
    let bottom = detail(compact, palette, 40_000.0, None);
    assert_eq!(top.commands[0].shape, 9);
    assert_eq!(top.commands[0].y, TOP_BAR);
    assert_eq!(top.commands.iter().filter(|c| c.shape == 10).count(), 1);
    assert_eq!(
        top.commands.last().unwrap().y,
        bottom.commands.last().unwrap().y
    );
    assert_eq!(
        top.commands[1].y - bottom.commands[1].y,
        max_scroll(compact)
    );
}
