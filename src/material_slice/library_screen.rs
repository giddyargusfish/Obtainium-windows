//! Multi-row QA screen over the exact-frame library and the one-use foreground
//! detail controller. Authored sources and replies only: no transport, profile,
//! package action or production route. Replies arrive through the window's own
//! message queue, so identity changes can happen while one is in flight.
use super::{Bounds, LIST_TOP, Layout, Palette, Scene, checked, compact};
use obtainium_windows::{
    Tracked,
    foreground_release::ForegroundRelease,
    material_view::{
        foreground::{Check, Detail},
        library::{Frame, Hit, Row},
    },
    release_binding::Reply,
    view::{Collapsed, Group, GroupKey, Settings, Sort},
};
use std::{cell::RefCell, time::SystemTime};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{InvalidateRect, UpdateWindow},
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
        Input::KeyboardAndMouse::{
            VK_BACK, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT,
            VK_SPACE, VK_TAB, VK_UP,
        },
        WindowsAndMessaging::{
            DispatchMessageW, GWL_STYLE, GetWindowLongW, MSG, PM_REMOVE, PeekMessageW,
            PostMessageW, SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetWindowPos, WM_APP, WM_KEYDOWN,
            WM_MOUSEWHEEL,
        },
    },
};

#[path = "library_screen/a11y.rs"]
pub(super) mod a11y;
#[path = "library_screen/a11y_client.rs"]
mod a11y_client;

use a11y::{Action, Id, Node};

/// Fixture-only: the automation client asks the window thread for a state.
pub(super) const PRESET_SIGNAL: u32 = WM_APP + 64;
pub(super) const ROW_PITCH: f32 = 72.0;
pub(super) const REPLY_SIGNAL: u32 = WM_APP + 62;
/// Posted after a paint that changed what automation sees.
pub(super) const ANNOUNCE_SIGNAL: u32 = WM_APP + 65;
const REFRESH: fn(f32) -> Bounds = |x| Bounds(x + 211.0, 291.0, x + 331.0, 332.0);

pub(super) struct RowText {
    pub name: String,
    pub latest: String,
    pub selected: bool,
    pub focused: bool,
    /// Set for a category header, with whether its apps are hidden.
    pub header: Option<bool>,
}

type RowKey = (String, Option<GroupKey>);

fn row_key(row: &Row) -> RowKey {
    match row {
        Row::App(source) => (source.repo.key(), source.group.clone()),
        Row::Header { group, .. } => (String::new(), Some(group.clone())),
    }
}

struct Inner {
    grouped: bool,
    collapsed: Collapsed,
    /// Header targets as last painted, named by category.
    headers: Vec<(Bounds, GroupKey)>,
    tracked: Vec<Tracked>,
    frame: Frame,
    detail: Detail,
    /// Targets as last painted, which may be older than `frame`.
    rows: Vec<(Bounds, Hit)>,
    refresh: Option<Bounds>,
    text: Vec<String>,
    view: View,
    started: Vec<Check>,
    queued: Vec<Option<(Check, Reply<ForegroundRelease>)>>,
    accepted: Vec<bool>,
    /// What automation sees, rebuilt at each paint.
    nodes: Vec<Node>,
    /// The nodes listeners were last told about.
    announced: Vec<Node>,
    announcing: bool,
    /// The latest announced changes, for the fixture checks.
    changes: Vec<a11y::Change>,
    /// One serial per listed row for as long as it stays listed. A source can
    /// appear once in each of its categories; a header has no source.
    serials: Vec<(RowKey, u32)>,
    next_serial: u32,
}

impl Inner {
    fn assign_serials(&mut self) {
        let listed: Vec<RowKey> = self.frame.rows().iter().map(row_key).collect();
        self.serials.retain(|(key, _)| listed.contains(key));
        for key in listed {
            if !self.serials.iter().any(|(known, _)| *known == key) {
                self.next_serial += 1;
                self.serials.push((key, self.next_serial));
            }
        }
    }

    fn serial(&self, key: &RowKey) -> u32 {
        (self.serials.iter())
            .find_map(|(known, serial)| (known == key).then_some(*serial))
            .unwrap_or(0)
    }

    fn header_position(&self, want: &GroupKey) -> Option<usize> {
        (self.frame.rows().iter())
            .position(|row| matches!(row, Row::Header { group, .. } if group == want))
    }

    /// Rebuild after the library, grouping or a category's state changed.
    fn rebuild(&mut self) {
        self.frame = build(&self.tracked, self.grouped, &self.collapsed);
        self.assign_serials();
        self.detail.reconcile(&self.frame, &self.tracked);
        if let Some(group) = &self.view.header
            && self.header_position(group).is_none()
        {
            self.view.header = None;
        }
    }

    /// Show or hide a listed category. Hiding the selected app's only row
    /// closes its detail and retires its check.
    fn toggle(&mut self, group: &GroupKey) -> bool {
        if self.header_position(group).is_none() {
            return false;
        }
        self.collapsed.toggle(Group::Category, group.clone());
        self.rebuild();
        true
    }

    fn button(&self, id: Id, name: &str, bounds: Bounds) -> Node {
        Node {
            id,
            name: name.into(),
            help: String::new(),
            bounds: Some(bounds),
            selected: false,
            focused: id == Id::Refresh && self.view.focus == Focus::Refresh,
        }
    }

    /// Text painted in the detail area, in draw order. Painted buttons that do
    /// nothing here are reported as text, never as buttons.
    fn detail_text(&mut self, scene: &Scene, left: f32, top: f32, bottom: f32) {
        let mut n = 0;
        for command in scene.commands.iter().filter(|c| matches!(c.shape, 3 | 8)) {
            if command.x < left {
                continue;
            }
            // Each text command points at a live string owned by the scene.
            let text = String::from_utf16_lossy(unsafe {
                std::slice::from_raw_parts(command.text, command.len as usize)
            });
            if text == "Refresh" {
                continue;
            }
            let visible = Bounds(
                command.x,
                command.y.max(top),
                command.right,
                command.bottom.min(bottom),
            );
            self.nodes.push(Node {
                id: Id::Text(n),
                name: text,
                help: String::new(),
                bounds: (visible.1 < visible.3).then_some(visible),
                selected: false,
                focused: false,
            });
            n += 1;
        }
    }
}

/// Which keyboard stop has focus. No ring is drawn until a key is used.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Focus {
    #[default]
    None,
    List,
    Refresh,
}

#[derive(Default)]
struct View {
    /// Single-pane only: the detail page is showing over the list.
    open: bool,
    /// Scroll the list so the selection is visible at the next paint.
    reveal: bool,
    list_scroll: f32,
    detail_scroll: f32,
    focus: Focus,
    /// The keyboard is on this category header instead of an app row.
    header: Option<GroupKey>,
    back: Option<Bounds>,
}

/// Space kept under the last row so the Add button never covers it.
const FAB_SPACE: f32 = 70.0;

fn max_list_scroll(layout: Layout, rows: usize) -> f32 {
    let content = layout.row.3 + rows.saturating_sub(1) as f32 * ROW_PITCH;
    (content + FAB_SPACE - layout.height).max(0.0)
}

pub(super) struct Screen(RefCell<Inner>);

fn build(tracked: &[Tracked], grouped: bool, collapsed: &Collapsed) -> Frame {
    let settings = Settings {
        sort: Sort::Added,
        group: if grouped {
            Group::Category
        } else {
            Group::None
        },
        ..Default::default()
    };
    let make =
        |apps: &[Tracked]| Frame::build(apps, "", settings, collapsed, |_| Default::default());
    // An ambiguous library shows no rows, which also retires any selection.
    make(tracked).or_else(|_| make(&[])).unwrap()
}

/// The demo sources with categories: one in two, one in one and one in none.
fn categorized() -> Vec<Tracked> {
    let mut apps = demo().to_vec();
    apps[0].labels.categories = vec!["Art".into(), "Tools".into()];
    apps[1].labels.categories = vec!["Tools".into()];
    apps
}

fn demo() -> [Tracked; 3] {
    [
        checked::app("fixture/demo-notes", "Demo Notes", "v9.8.6"),
        checked::app("fixture/demo-notes-fork", "Demo Notes", "v2.0.0"),
        checked::app("fixture/demo-paint", "Demo Paint", "v5.1.0"),
    ]
}

impl Screen {
    pub(super) fn new() -> Self {
        let tracked = demo().to_vec();
        let mut inner = Inner {
            grouped: false,
            collapsed: Collapsed::default(),
            headers: Vec::new(),
            frame: build(&tracked, false, &Collapsed::default()),
            tracked,
            detail: Detail::default(),
            rows: Vec::new(),
            refresh: None,
            text: Vec::new(),
            view: View::default(),
            started: Vec::new(),
            queued: Vec::new(),
            accepted: Vec::new(),
            nodes: Vec::new(),
            announced: Vec::new(),
            announcing: false,
            changes: Vec::new(),
            serials: Vec::new(),
            next_serial: 0,
        };
        inner.assign_serials();
        Self(RefCell::new(inner))
    }

    pub(super) fn scene(&self, layout: Layout, p: Palette) -> Scene {
        let inner = &mut *self.0.borrow_mut();
        inner.rows.clear();
        inner.headers.clear();
        inner.nodes.clear();
        inner.refresh = None;
        inner.view.back = None;
        let card = inner.detail.card(
            &inner.frame,
            &inner.tracked,
            &checked::device(),
            None,
            SystemTime::now(),
        );
        if card.is_none() {
            inner.view.open = false;
        }
        let selected = inner.detail.selected().cloned();
        let detail_page = layout.split.is_none() && inner.view.open;
        let scene = if detail_page {
            let max = compact::max_scroll(layout);
            inner.view.detail_scroll = inner.view.detail_scroll.clamp(0.0, max);
            let scroll = inner.view.detail_scroll;
            let pane = compact::Viewport::new(layout.width);
            inner.view.back = Some(Bounds(
                pane.left + 7.0,
                6.0,
                pane.left + 52.0,
                compact::TOP_BAR - 6.0,
            ));
            inner.refresh = compact::refresh_bounds(layout, scroll);
            let mut scene = compact::detail(layout, p, scroll, card.as_ref());
            if inner.view.focus == Focus::Refresh
                && let Some(bounds) = inner.refresh
            {
                scene.outline(p.ink, bounds, 21.0);
            }
            if let Some(bounds) = inner.view.back {
                let back = inner.button(Id::Back, "Back", bounds);
                inner.nodes.push(back);
            }
            inner.detail_text(&scene, pane.left, compact::TOP_BAR, layout.height);
            if let Some(bounds) = inner.refresh {
                let refresh = inner.button(Id::Refresh, "Refresh", bounds);
                inner.nodes.push(refresh);
            }
            scene
        } else {
            let mut rows = Vec::new();
            let mut positions = Vec::new();
            for (position, row) in inner.frame.rows().iter().enumerate() {
                let on_list = inner.view.focus == Focus::List;
                match row {
                    Row::Header {
                        group,
                        label,
                        count,
                        collapsed,
                    } => rows.push(RowText {
                        name: format!("{label} ({count})"),
                        latest: String::new(),
                        selected: false,
                        focused: on_list && inner.view.header.as_ref() == Some(group),
                        header: Some(*collapsed),
                    }),
                    Row::App(source) => {
                        let Some(app) = inner.tracked.iter().find(|app| app.repo == source.repo)
                        else {
                            continue;
                        };
                        let is_selected = selected.as_ref() == Some(source);
                        let shown = card.as_ref().filter(|_| is_selected);
                        rows.push(RowText {
                            name: shown
                                .map_or_else(|| app.labels.name.clone(), |card| card.name.clone()),
                            latest: shown.map_or_else(
                                || "Latest: Not checked".into(),
                                |card| card.latest.clone(),
                            ),
                            selected: is_selected,
                            focused: is_selected && on_list && inner.view.header.is_none(),
                            header: None,
                        });
                    }
                }
                positions.push(position);
            }
            let max = max_list_scroll(layout, rows.len());
            if std::mem::take(&mut inner.view.reveal)
                && let Some(at) = (rows.iter().position(|row| row.focused))
                    .or_else(|| rows.iter().position(|row| row.selected))
            {
                let top = at as f32 * ROW_PITCH;
                let lowest = layout.row.3 + top + FAB_SPACE - layout.height;

                inner.view.list_scroll = inner.view.list_scroll.min(top).max(lowest);
            }
            inner.view.list_scroll = inner.view.list_scroll.clamp(0.0, max);
            let scroll = inner.view.list_scroll;
            let pane = compact::Viewport::new(layout.width);
            let fab_top = layout.height - 59.0;
            for (at, &position) in positions.iter().enumerate() {
                // Only the part of a row that was actually visible is a target.
                let mut bounds = layout.row_bounds(at as f32 * ROW_PITCH - scroll);
                if layout.split.is_none() {
                    bounds.0 = pane.left + 14.0;
                    bounds.2 = pane.left + pane.width - 14.0;
                }
                bounds.1 = bounds.1.max(LIST_TOP);
                bounds.3 = bounds.3.min(fab_top);
                if bounds.1 >= bounds.3 {
                    continue;
                }
                if let Row::Header { group, .. } = &inner.frame.rows()[position] {
                    inner.headers.push((bounds, group.clone()));
                } else if let Some(hit) = inner.frame.hit(position) {
                    inner.rows.push((bounds, hit));
                }
            }
            let listed_left = match layout.split {
                Some(_) => Bounds(0.0, LIST_TOP, layout.split.unwrap_or(0.0), layout.height),
                None => Bounds(pane.left, LIST_TOP, pane.left + pane.width, layout.height),
            };
            inner.nodes.push(Node {
                id: Id::List,
                name: "Apps".into(),
                help: String::new(),
                bounds: Some(listed_left),
                selected: false,
                focused: false,
            });
            for (at, (row, &position)) in rows.iter().zip(&positions).enumerate() {
                let mut bounds = layout.row_bounds(at as f32 * ROW_PITCH - scroll);
                if layout.split.is_none() {
                    bounds.0 = pane.left + 14.0;
                    bounds.2 = pane.left + pane.width - 14.0;
                }
                bounds.1 = bounds.1.max(LIST_TOP);
                bounds.3 = bounds.3.min(layout.height);
                let key = row_key(&inner.frame.rows()[position]);
                let serial = inner.serial(&key);
                let (id, name) = match row.header {
                    Some(collapsed) => {
                        let state = if collapsed { "collapsed" } else { "expanded" };
                        (Id::Header(serial), format!("{}, {state}", row.name))
                    }
                    None => (Id::Row(serial), format!("{}, {}", row.name, row.latest)),
                };
                inner.nodes.push(Node {
                    id,
                    name,
                    help: key.0,
                    bounds: (bounds.1 < bounds.3).then_some(bounds),
                    selected: row.selected,
                    focused: row.focused,
                });
            }
            let detail = layout.split.filter(|_| card.is_some());
            if let Some(split) = detail {
                inner.refresh = Some(REFRESH(split + 24.0));
            }
            let mut scene = layout.centered_pane(|layout| {
                layout.scene_rows(
                    p,
                    detail.is_some(),
                    false,
                    card.as_ref(),
                    Some((&rows, scroll)),
                )
            });
            if inner.view.focus == Focus::Refresh
                && let Some(bounds) = inner.refresh
            {
                scene.outline(p.ink, bounds, 21.0);
            }
            if let Some(split) = detail {
                inner.detail_text(&scene, split, 57.0, layout.height);
            }
            if let Some(bounds) = inner.refresh {
                let refresh = inner.button(Id::Refresh, "Refresh", bounds);
                inner.nodes.push(refresh);
            }
            scene
        };
        inner.text = scene
            .held
            .iter()
            .map(|text| String::from_utf16_lossy(text))
            .collect();
        scene
    }

    /// Returns whether the screen changed.
    /// Events are not raised from inside painting, so queue one announcement.
    pub(super) fn painted(&self, window: HWND) {
        let inner = &mut *self.0.borrow_mut();
        if !inner.announcing && !a11y::changes(&inner.announced, &inner.nodes).is_empty() {
            inner.announcing = unsafe { PostMessageW(window, ANNOUNCE_SIGNAL, 0, 0) } != 0;
        }
    }

    pub(super) fn announce(&self, window: HWND) {
        let changes = {
            let inner = &mut *self.0.borrow_mut();
            inner.announcing = false;
            let changes = a11y::changes(&inner.announced, &inner.nodes);
            inner.announced = inner.nodes.clone();
            inner.changes = changes.clone();
            changes
        };
        a11y::raise(window, &changes);
    }

    pub(super) fn click(&self, x: f32, y: f32) -> bool {
        let inner = &mut *self.0.borrow_mut();
        inner.view.focus = Focus::None;
        if inner.view.back.is_some_and(|bounds| bounds.contains(x, y)) {
            inner.view.open = false;
            return true;
        }
        let header = inner
            .headers
            .iter()
            .find(|(bounds, _)| bounds.contains(x, y));
        if let Some(group) = header.map(|(_, group)| group.clone()) {
            inner.view.header = None;
            return inner.toggle(&group);
        }
        if let Some((_, hit)) = inner.rows.iter().find(|(bounds, _)| bounds.contains(x, y)) {
            inner.view.header = None;
            let chosen = inner.detail.select(&inner.frame, hit, &inner.tracked);
            if chosen {
                inner.view.open = true;
                inner.view.detail_scroll = 0.0;
            }
            return chosen;
        }
        if inner.refresh.is_some_and(|bounds| bounds.contains(x, y))
            && let Some(check) = inner.detail.start(&inner.frame, &inner.tracked)
        {
            inner.started.push(check);
            return true;
        }
        false
    }

    /// Scroll by `delta` logical pixels, positive downwards.
    pub(super) fn wheel(&self, layout: Layout, delta: f32) -> bool {
        let inner = &mut *self.0.borrow_mut();
        let rows = inner.frame.rows().len();
        let view = &mut inner.view;
        let (at, max) = if layout.split.is_none() && view.open {
            (&mut view.detail_scroll, compact::max_scroll(layout))
        } else {
            (&mut view.list_scroll, max_list_scroll(layout, rows))
        };
        let next = (*at + delta).clamp(0.0, max);
        let changed = next != *at;
        *at = next;
        changed
    }

    /// Arrows, Home and End move the selection; Tab moves between the list and
    /// Refresh; Enter or Space activates; Escape or Backspace leaves a detail
    /// page; F5 starts a check.
    pub(super) fn key(&self, layout: Layout, key: u16, shift: bool) -> bool {
        let inner = &mut *self.0.borrow_mut();
        let detail_page = layout.split.is_none() && inner.view.open;
        let has_detail = inner.detail.selected().is_some();
        let refresh_reachable = has_detail && (detail_page || layout.split.is_some());
        let listed = inner.frame.rows().len();
        let current = match &inner.view.header {
            Some(group) => inner.header_position(group),
            None => (inner.detail.selected()).and_then(|row| inner.frame.reconcile(row)),
        };
        let target = match key {
            VK_UP => Some(current.map_or(0, |at| at.saturating_sub(1))),
            VK_DOWN => Some(current.map_or(0, |at| at + 1)),
            VK_HOME => Some(0),
            VK_END => Some(listed.saturating_sub(1)),
            _ => None,
        };
        if let Some(target) = target {
            if detail_page {
                let max = compact::max_scroll(layout);
                let next = match key {
                    VK_UP => inner.view.detail_scroll - 24.0,
                    VK_DOWN => inner.view.detail_scroll + 24.0,
                    VK_HOME => 0.0,
                    _ => max,
                };
                inner.view.detail_scroll = next.clamp(0.0, max);
                return true;
            }
            if listed == 0 {
                return false;
            }
            let position = target.min(listed - 1);
            inner.view.focus = Focus::List;
            inner.view.reveal = true;
            if let Row::Header { group, .. } = &inner.frame.rows()[position] {
                inner.view.header = Some(group.clone());
                return true;
            }
            inner.view.header = None;
            let Some(hit) = inner.frame.hit(position) else {
                return false;
            };
            return inner.detail.select(&inner.frame, &hit, &inner.tracked);
        }
        let on_header =
            (inner.view.header.clone()).filter(|_| inner.view.focus == Focus::List && !detail_page);
        if let Some(group) = on_header {
            let closed = matches!(
                inner
                    .header_position(&group)
                    .map(|at| &inner.frame.rows()[at]),
                Some(Row::Header {
                    collapsed: true,
                    ..
                })
            );
            let toggles = match key {
                VK_RETURN | VK_SPACE => true,
                VK_LEFT => !closed,
                VK_RIGHT => closed,
                _ => false,
            };
            if toggles {
                inner.view.reveal = true;
                return inner.toggle(&group);
            }
            if matches!(key, VK_RETURN | VK_SPACE | VK_LEFT | VK_RIGHT) {
                return false;
            }
        }
        match key {
            VK_TAB => {
                inner.view.focus = if detail_page {
                    Focus::Refresh
                } else if !refresh_reachable {
                    Focus::List
                } else {
                    // Two stops, so Shift+Tab lands on the other one as well.
                    match (inner.view.focus, shift) {
                        (Focus::List, _) => Focus::Refresh,
                        (Focus::None, true) => Focus::Refresh,
                        _ => Focus::List,
                    }
                };
                true
            }
            VK_ESCAPE | VK_BACK if detail_page => {
                inner.view.open = false;
                inner.view.focus = Focus::List;
                inner.view.reveal = true;
                true
            }
            VK_RETURN | VK_SPACE if inner.view.focus == Focus::List && has_detail => {
                if layout.split.is_none() {
                    inner.view.open = true;
                    inner.view.detail_scroll = 0.0;
                    inner.view.focus = Focus::Refresh;
                }
                true
            }
            VK_RETURN | VK_SPACE | VK_F5
                if refresh_reachable && (key == VK_F5 || inner.view.focus == Focus::Refresh) =>
            {
                let Some(check) = inner.detail.start(&inner.frame, &inner.tracked) else {
                    return false;
                };
                inner.started.push(check);
                true
            }
            _ => false,
        }
    }

    pub(super) fn deliver(&self, slot: usize) {
        let inner = &mut *self.0.borrow_mut();
        let Some((check, reply)) = inner.queued.get_mut(slot).and_then(Option::take) else {
            return;
        };
        let accepted = inner
            .detail
            .finish(&inner.frame, &inner.tracked, &check, reply);
        inner.accepted.push(accepted);
    }

    /// Replace the library without repainting: old targets stay until paint.
    fn replace(&self, tracked: Vec<Tracked>) {
        let inner = &mut *self.0.borrow_mut();
        inner.tracked = tracked;
        inner.rebuild();
    }

    /// Fixture-only: switch category grouping, with every category expanded.
    fn group(&self, grouped: bool) {
        let inner = &mut *self.0.borrow_mut();
        inner.grouped = grouped;
        inner.collapsed = Collapsed::default();
        inner.view.header = None;
        inner.view.list_scroll = 0.0;
        inner.rebuild();
    }

    fn nodes(&self) -> Vec<Node> {
        self.0.borrow().nodes.clone()
    }

    /// An automation request. It names a source by serial, never by position.
    fn act(&self, action: Action) -> bool {
        let inner = &mut *self.0.borrow_mut();
        let id = match action {
            Action::Select(serial) => Id::Row(serial),
            Action::Focus(id) | Action::Invoke(id) => id,
        };
        // The element must be on the screen as currently painted.
        if !inner.nodes.iter().any(|node| node.id == id) {
            return false;
        }
        match id {
            Id::Header(serial) => {
                let Some(group) = inner.frame.rows().iter().find_map(|row| match row {
                    Row::Header { group, .. } if inner.serial(&row_key(row)) == serial => {
                        Some(group.clone())
                    }
                    _ => None,
                }) else {
                    return false;
                };
                if matches!(action, Action::Focus(_)) {
                    inner.view.focus = Focus::List;
                    inner.view.header = Some(group);
                    inner.view.reveal = true;
                    true
                } else {
                    inner.toggle(&group)
                }
            }
            Id::Row(serial) => {
                let Some(hit) = inner.frame.rows().iter().enumerate().find_map(|(at, row)| {
                    (matches!(row, Row::App(_)) && inner.serial(&row_key(row)) == serial)
                        .then(|| inner.frame.hit(at))
                        .flatten()
                }) else {
                    return false;
                };
                if !inner.detail.select(&inner.frame, &hit, &inner.tracked) {
                    return false;
                }
                inner.view.header = None;
                inner.view.reveal = true;
                inner.view.detail_scroll = 0.0;
                match action {
                    Action::Focus(_) => inner.view.focus = Focus::List,
                    Action::Invoke(_) => inner.view.open = true,
                    Action::Select(_) => {}
                }
                true
            }
            Id::Refresh => match action {
                Action::Focus(_) => {
                    inner.view.focus = Focus::Refresh;
                    true
                }
                _ => {
                    let Some(check) = inner.detail.start(&inner.frame, &inner.tracked) else {
                        return false;
                    };
                    inner.started.push(check);
                    true
                }
            },
            Id::Back if matches!(action, Action::Invoke(_)) => {
                inner.view.open = false;
                inner.view.reveal = true;
                true
            }
            _ => false,
        }
    }

    /// Fixture states the automation client can ask for.
    pub(super) fn preset(&self, window: HWND, which: usize) {
        match which {
            a11y_client::WIDE => resize(window, 1251, 675),
            a11y_client::NARROW => resize(window, 432, 672),
            other => {
                self.group(other == a11y_client::GROUPED);
                self.replace(match other {
                    a11y_client::DEMO => demo().to_vec(),
                    a11y_client::GROUPED => categorized(),
                    a11y_client::MANY => many(),
                    _ => Vec::new(),
                });
                paint(window);
            }
        }
    }

    fn check(&self) -> Check {
        self.0
            .borrow()
            .started
            .last()
            .expect("a started check")
            .clone()
    }

    fn shows(&self, want: &str) -> bool {
        self.0.borrow().text.iter().any(|text| text == want)
    }

    fn packages(&self) -> Vec<String> {
        let inner = self.0.borrow();
        let exe = inner.text.iter().filter(|text| text.ends_with(".exe"));
        exe.cloned().collect()
    }

    fn selected(&self) -> Option<String> {
        self.0.borrow().detail.selected().map(|row| row.repo.key())
    }
}

fn paint(window: HWND) {
    unsafe {
        InvalidateRect(window, std::ptr::null(), 0);
        UpdateWindow(window);
    }
}

/// Paint, deliver the announcement and return what it said.
fn announced(window: HWND, screen: &Screen) -> Vec<a11y::Change> {
    screen.0.borrow_mut().changes.clear();
    paint(window);
    let mut message = MSG::default();
    let announce = ANNOUNCE_SIGNAL;
    while unsafe { PeekMessageW(&mut message, window, announce, announce, PM_REMOVE) } != 0 {
        unsafe {
            DispatchMessageW(&message);
        }
    }
    std::mem::take(&mut screen.0.borrow_mut().changes)
}

/// Queue a reply for `app` under `check`; nothing is delivered until `pump`.
fn post(window: HWND, screen: &Screen, check: &Check, app: &Tracked, file: &str, tag: &str) {
    let path = app.repo.key();
    let slot = {
        let mut inner = screen.0.borrow_mut();
        let reply = checked::reply(app, &path, file, tag, true);
        inner.queued.push(Some((check.clone(), reply)));
        inner.queued.len() - 1
    };
    assert_ne!(unsafe { PostMessageW(window, REPLY_SIGNAL, slot, 0) }, 0);
}

fn pump(window: HWND, screen: &Screen) -> Vec<bool> {
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, window, REPLY_SIGNAL, REPLY_SIGNAL, PM_REMOVE) } != 0
    {
        unsafe {
            DispatchMessageW(&message);
        }
    }
    paint(window);
    std::mem::take(&mut screen.0.borrow_mut().accepted)
}

fn many() -> Vec<Tracked> {
    (1..=12)
        .map(|i| {
            let path = format!("fixture/sample-{i}");
            checked::app(&path, &format!("Sample {i}"), "v1.0.0")
        })
        .collect()
}

fn press(window: HWND, key: u16) {
    unsafe {
        SendMessageW(window, WM_KEYDOWN, key as usize, 1);
        UpdateWindow(window);
    }
}

fn wheel(window: HWND, notches: i16) {
    unsafe {
        let delta = (notches * 120) as u16 as usize;
        SendMessageW(window, WM_MOUSEWHEEL, delta << 16, 0);
        UpdateWindow(window);
    }
}

/// Set the client area in logical pixels and paint it.
fn resize(window: HWND, width: i32, height: i32) {
    unsafe {
        let dpi = GetDpiForWindow(window).max(96);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width * dpi as i32 / 96,
            bottom: height * dpi as i32 / 96,
        };
        let style = GetWindowLongW(window, GWL_STYLE) as u32;
        assert_ne!(AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi), 0);
        let size = (rect.right - rect.left, rect.bottom - rect.top);
        let flags = SWP_NOMOVE | SWP_NOZORDER;
        assert_ne!(
            SetWindowPos(window, std::ptr::null_mut(), 0, 0, size.0, size.1, flags),
            0
        );
    }
    paint(window);
}

fn scrolling_and_keyboard(window: HWND, screen: &Screen, click: &dyn Fn(i32, i32)) {
    let selected = || screen.selected().unwrap_or_default();
    let focus = || screen.0.borrow().view.focus;
    let scrolled = || screen.0.borrow().view.list_scroll;
    screen.replace(Vec::new());
    screen.replace(many());
    paint(window);
    assert_eq!(screen.selected(), None);

    // The wheel moves the rows and their click targets together.
    wheel(window, -2);
    assert_eq!(scrolled(), 144.0);
    click(200, 190);
    assert_eq!(selected(), "fixture/sample-3");
    wheel(window, -100);
    let bottom = scrolled();
    assert!(bottom > 144.0);
    wheel(window, -1);
    assert_eq!(scrolled(), bottom);
    // The bar above the rows and the Add button take no row click.
    wheel(window, 100);
    wheel(window, -1);
    click(200, 140);
    click(440, 643);
    assert_eq!(selected(), "fixture/sample-3");

    // Arrows move the selection and keep it in view.
    press(window, VK_HOME);
    assert_eq!(selected(), "fixture/sample-1");
    assert_eq!((focus(), scrolled()), (Focus::List, 0.0));
    press(window, VK_UP);
    assert_eq!(selected(), "fixture/sample-1");
    press(window, VK_END);
    assert_eq!(selected(), "fixture/sample-12");
    assert_eq!(scrolled(), bottom);
    press(window, VK_UP);
    assert_eq!(selected(), "fixture/sample-11");

    // Tab reaches Refresh; Enter and F5 start one check each.
    let before = screen.0.borrow().started.len();
    press(window, VK_RETURN);
    assert_eq!(screen.0.borrow().started.len(), before);
    press(window, VK_TAB);
    assert_eq!(focus(), Focus::Refresh);
    press(window, VK_RETURN);
    assert!(screen.shows("Latest: Checking"));
    press(window, VK_F5);
    assert_eq!(screen.0.borrow().started.len(), before + 2);
    press(window, VK_TAB);
    assert_eq!(focus(), Focus::List);
    // A pointer click drops the focus ring.
    click(200, 190);
    assert_eq!(focus(), Focus::None);
}

fn narrow(window: HWND, screen: &Screen, click: &dyn Fn(i32, i32)) {
    let open = || screen.0.borrow().view.open;
    let [notes, fork, _] = demo();
    screen.replace(Vec::new());
    screen.replace(demo().to_vec());
    resize(window, 432, 672);
    assert!(screen.shows("Demo Paint"));
    assert!(!screen.shows("Release notes"));
    assert_eq!(screen.selected(), None);

    click(100, 262);
    assert!(open());
    assert!(screen.shows("Recorded version: v2.0.0"));
    assert!(!screen.shows("Demo Paint"));
    // Refresh sits at (220, 282) to (330, 323) until the page scrolls.
    click(270, 300);
    let check = screen.check();
    assert!(screen.shows("Latest: Checking"));
    // Leaving the page keeps the check; its reply shows on the list row.
    click(30, 30);
    assert!(!open());
    assert!(screen.shows("Demo Paint"));
    post(window, screen, &check, &fork, "DemoNotesFork", "v2.1.0");
    assert_eq!(pump(window, screen), [true]);
    assert!(screen.shows("Latest: v2.1.0"));

    // The same reply path stays strict on the narrow page.
    click(100, 190);
    assert_eq!(
        screen.selected().as_deref(),
        Some(notes.repo.key().as_str())
    );
    post(window, screen, &check, &fork, "Late", "v9.9.9");
    assert_eq!(pump(window, screen), [false]);
    assert!(screen.packages().is_empty());

    // Scrolled controls move with the page and never reach under the Back bar.
    wheel(window, -100);
    let started = screen.0.borrow().started.len();
    click(270, 300);
    assert_eq!(screen.0.borrow().started.len(), started);
    press(window, VK_ESCAPE);
    assert!(!open());

    // Keyboard: select, open, and leave.
    press(window, VK_DOWN);
    press(window, VK_RETURN);
    assert!(open());
    press(window, VK_BACK);
    assert!(!open());

    // A removed source closes its page.
    press(window, VK_RETURN);
    screen.replace(Vec::new());
    paint(window);
    assert!(!open());
    assert!(!screen.shows("Release notes"));
}

fn announcements(window: HWND, screen: &Screen) {
    use a11y::Change;
    resize(window, 1251, 675);
    screen.group(false);
    screen.replace(Vec::new());
    announced(window, screen);
    screen.replace(categorized());
    screen.group(true);
    let listed = announced(window, screen);
    assert!(listed.contains(&Change::Structure(Id::List)));
    // Nothing changed, so nothing is said again.
    assert_eq!(announced(window, screen), []);
    let ids = || screen.nodes().iter().map(|n| n.id).collect::<Vec<_>>();
    let id = |at: usize| {
        let list = |id: &Id| matches!(id, Id::Row(_) | Id::Header(_));
        ids()
            .into_iter()
            .filter(list)
            .nth(at)
            .expect("a listed row")
    };

    press(window, VK_HOME);
    assert_eq!(announced(window, screen), [Change::Focus(id(0))]);
    press(window, VK_DOWN);
    let notes = id(1);
    let chosen = announced(window, screen);
    assert!(chosen.contains(&Change::Selected(notes)));
    assert_eq!(chosen.last(), Some(&Change::Focus(notes)));

    // Closing one of two categories moves selection to the other occurrence.
    press(window, VK_UP);
    let art = id(0);
    announced(window, screen);
    press(window, VK_RETURN);
    let moved = announced(window, screen);
    assert!(moved.contains(&Change::Structure(Id::List)));
    assert!(moved.contains(&Change::Name(
        art,
        "Art (1), expanded".into(),
        "Art (1), collapsed".into()
    )));
    assert!(
        moved
            .iter()
            .any(|c| matches!(c, Change::Selected(row) if *row != notes))
    );
    assert!(!moved.contains(&Change::SelectionCleared));
    // Closing the last one clears it, and the detail controls leave with it.
    press(window, VK_DOWN);
    press(window, VK_RETURN);
    let cleared = announced(window, screen);
    assert!(cleared.contains(&Change::SelectionCleared));
    assert!(cleared.contains(&Change::Structure(Id::Root)));
    screen.group(false);
    screen.replace(demo().to_vec());
    paint(window);
}

fn categories(window: HWND, screen: &Screen, click: &dyn Fn(i32, i32)) {
    let row = |position: i32| click(200, 190 + position * ROW_PITCH as i32);
    let selected = || screen.selected().unwrap_or_default();
    let header = || screen.0.borrow().view.header.clone();
    resize(window, 1251, 675);
    screen.replace(Vec::new());
    screen.group(true);
    screen.replace(categorized());
    paint(window);
    // Art, Notes, Tools, Notes, fork, Uncategorized, Paint.
    for heading in ["Art (1)", "Tools (2)"] {
        assert!(screen.shows(heading));
    }

    // Only the chosen occurrence of a twice-listed source is selected.
    row(3);
    assert_eq!(selected(), "fixture/demo-notes");
    let selected_rows = || {
        let nodes = screen.nodes();
        nodes.iter().filter(|node| node.selected).count()
    };
    paint(window);
    assert_eq!(selected_rows(), 1);
    click(533 + 270, 311);
    let check = screen.check();
    let [notes, _, _] = demo();

    // Closing its category keeps the other occurrence and the running check.
    row(2);
    assert_eq!(selected(), "fixture/demo-notes");
    paint(window);
    assert!(screen.shows("Latest: Checking"));
    // Closing the only category still showing it retires the check.
    post(window, screen, &check, &notes, "Late", "v9.8.7");
    row(0);
    assert_eq!(screen.selected(), None);
    assert_eq!(pump(window, screen), [false]);
    // A painted target is dead once a header moved it.
    row(0);
    row(2);
    assert_eq!(screen.selected(), None);
    paint(window);

    // Keyboard: headers are stops; Left and Right only close and open.
    screen.group(true);
    paint(window);
    press(window, VK_HOME);
    assert!(header().is_some());
    assert_eq!(screen.selected(), None);
    let count = || screen.0.borrow().frame.rows().len();
    assert_eq!(count(), 7);
    press(window, VK_RIGHT);
    assert_eq!(count(), 7);
    press(window, VK_LEFT);
    assert_eq!(count(), 6);
    press(window, VK_LEFT);
    assert_eq!(count(), 6);
    press(window, VK_RETURN);
    assert_eq!(count(), 7);
    press(window, VK_DOWN);
    assert_eq!(header(), None);
    assert_eq!(selected(), "fixture/demo-notes");
    press(window, VK_END);
    assert_eq!(selected(), "fixture/demo-paint");
    press(window, VK_UP);
    assert!(header().is_some());
    assert_eq!(selected(), "fixture/demo-paint");
    screen.group(false);
    screen.replace(demo().to_vec());
    paint(window);
}

/// Run the provider checks while this thread keeps dispatching.
pub(super) fn automate(window: HWND) {
    let _com = a11y::Apartment::enter();
    super::native_list::query_client(window, a11y_client::inspect).expect("UI Automation client");
}

/// Drive the screen through real clicks, posted replies and repaints.
pub(super) fn exercise(window: HWND, screen: &Screen, click: &dyn Fn(i32, i32)) {
    let [notes, fork, other] = demo();
    let row = |position: i32| click(200, 190 + position * ROW_PITCH as i32);
    let refresh = || click(533 + 270, 311);
    let checking = "Latest: Checking";
    let unchecked = "Latest: Not checked";

    assert!(screen.shows("Select an app to see details"));
    assert_eq!(screen.selected(), None);

    // A replies late, after the same-named B has been selected and checked.
    row(0);
    refresh();
    let first = screen.check();
    assert!(screen.shows(checking));
    row(1);
    assert!(screen.shows(unchecked));
    assert!(screen.shows("Recorded version: v2.0.0"));
    refresh();
    let second = screen.check();
    post(window, screen, &first, &notes, "Late", "v9.8.7");
    assert_eq!(pump(window, screen), [false]);
    assert!(screen.shows(checking));
    assert!(screen.packages().is_empty());
    // The right check with the wrong source's reply is also refused.
    post(window, screen, &second, &notes, "Late", "v9.8.7");
    post(window, screen, &second, &fork, "Fork", "v2.1.0");
    post(window, screen, &second, &fork, "Again", "v2.2.0");
    assert_eq!(pump(window, screen), [false, true, false]);
    assert!(screen.shows("Latest: v2.1.0"));
    assert_eq!(
        screen.packages(),
        ["Fork-x64-setup.exe", "Fork-arm64-setup.exe"]
    );

    // A newer check retires the older one for the same source.
    refresh();
    let older = screen.check();
    refresh();
    let newer = screen.check();
    assert!(screen.packages().is_empty());
    post(window, screen, &older, &fork, "Old", "v2.1.0");
    post(window, screen, &newer, &fork, "Fork", "v2.3.0");
    assert_eq!(pump(window, screen), [false, true]);
    assert!(screen.shows("Latest: v2.3.0"));

    // Reorder: the old painted target is dead, the selection follows its source.
    screen.replace(vec![fork.clone(), notes.clone(), other.clone()]);
    row(0);
    assert_eq!(screen.selected().as_deref(), Some(fork.repo.key().as_str()));
    paint(window);
    assert!(screen.shows("Latest: v2.3.0"));
    row(1);
    assert_eq!(
        screen.selected().as_deref(),
        Some(notes.repo.key().as_str())
    );
    assert!(screen.packages().is_empty());

    // A rules change and restore while a reply waits in the queue.
    refresh();
    let waiting = screen.check();
    post(window, screen, &waiting, &notes, "Late", "v9.8.7");
    let mut changed = notes.clone();
    changed.options.include_prereleases = !changed.options.include_prereleases;
    screen.replace(vec![fork.clone(), changed, other.clone()]);
    screen.replace(vec![fork.clone(), notes.clone(), other.clone()]);
    assert_eq!(pump(window, screen), [false]);
    assert!(screen.shows(unchecked));
    assert!(screen.packages().is_empty());

    // Removal and restore do not revive the selection or its check.
    refresh();
    let removed = screen.check();
    post(window, screen, &removed, &notes, "Late", "v9.8.7");
    screen.replace(vec![fork.clone(), other.clone()]);
    screen.replace(vec![fork.clone(), notes.clone(), other.clone()]);
    assert_eq!(pump(window, screen), [false]);
    assert_eq!(screen.selected(), None);
    assert!(screen.shows("Select an app to see details"));

    // A duplicated source shows no rows and accepts no reply.
    row(1);
    refresh();
    let ambiguous = screen.check();
    post(window, screen, &ambiguous, &notes, "Late", "v9.8.7");
    screen.replace(vec![notes.clone(), notes.clone()]);
    assert_eq!(pump(window, screen), [false]);
    assert!(!screen.shows("Demo Notes"));
    assert_eq!(screen.selected(), None);

    scrolling_and_keyboard(window, screen, click);
    narrow(window, screen, click);

    categories(window, screen, click);
    announcements(window, screen);

    // Settle for capture: B selected, checked (default) or another named view.
    resize(window, 1251, 675);
    screen.replace(demo().to_vec());
    paint(window);
    row(0);
    refresh();
    let stale = screen.check();
    row(1);
    refresh();
    let current = screen.check();
    post(window, screen, &stale, &notes, "Late", "v9.8.7");
    if std::env::var("OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW").as_deref() == Ok("checking") {
        assert_eq!(pump(window, screen), [false]);
        assert!(screen.shows(checking));
    } else {
        post(window, screen, &current, &fork, "DemoNotesFork", "v2.1.0");
        assert_eq!(pump(window, screen), [false, true]);
        assert!(screen.shows("Latest: v2.1.0"));
    }
    let view = std::env::var("OBTAINIUM_QA_MATERIAL_LIBRARY_VIEW").unwrap_or_default();
    match view.as_str() {
        "keyboard" => {
            press(window, VK_TAB);
            press(window, VK_TAB);
        }
        "grouped" | "collapsed" => {
            screen.group(true);
            screen.replace(categorized());
            paint(window);
            // Down to the second category header.
            press(window, VK_HOME);
            press(window, VK_DOWN);
            press(window, VK_DOWN);
            if view == "collapsed" {
                press(window, VK_RETURN);
            }
        }
        "scrolled" => {
            screen.replace(many());
            paint(window);
            press(window, VK_END);
        }
        "narrow-list" => {
            resize(window, 432, 672);
            press(window, VK_ESCAPE);
            assert!(screen.shows("Demo Paint"));
        }
        "narrow-detail" | "narrow-detail-end" => {
            resize(window, 432, 672);
            assert!(screen.shows("Latest: v2.1.0"));
            assert!(!screen.shows("Demo Paint"));
            if view == "narrow-detail-end" {
                press(window, VK_END);
            }
        }
        _ => {}
    }
}
