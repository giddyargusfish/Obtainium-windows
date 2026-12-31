//! UI Automation provider for the multi-row QA screen. A provider object holds
//! only a window handle and an element id. Every query and action is a message
//! to the window's thread, which repaints and answers from what it just drew,
//! so no screen state is shared with automation threads.
// The UI Automation constants are matched by their Windows names.
#![allow(non_upper_case_globals)]

#[path = "a11y_nulls.rs"]
mod nulls;

use super::{Bounds, Screen};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::SAFEARRAY,
            Ole::{SafeArrayCreateVector, SafeArrayPutElement},
            Variant::{VARIANT, VT_I4, VT_UNKNOWN},
        },
        UI::Accessibility::*,
    },
    core::{BOOL, Error, HRESULT, IUnknown, Interface, Result, implement},
};
use windows_sys::Win32::{
    Foundation::{HWND as RawHwnd, POINT},
    Graphics::Gdi::{ClientToScreen, InvalidateRect, UpdateWindow},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::GetFocus,
        WindowsAndMessaging::{SendMessageW, WM_APP},
    },
};

pub(in super::super) const SIGNAL: u32 = WM_APP + 63;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Id {
    Root,
    List,
    /// The serial belongs to one continuous stay of a source in the library.
    Row(u32),
    /// A category header; invoking it opens or closes the category.
    Header(u32),
    Refresh,
    Back,
    /// Nth piece of painted detail text.
    Text(u16),
}

#[derive(Clone)]
pub(super) struct Node {
    pub id: Id,
    pub name: String,
    pub help: String,
    /// Logical client pixels, already clipped; `None` when scrolled away.
    pub bounds: Option<Bounds>,
    pub selected: bool,
    pub focused: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Select(u32),
    Focus(Id),
    Invoke(Id),
}

enum Request {
    Read(Vec<(Node, UiaRect)>),
    Act(Action, bool),
}

/// What a listening client is told after the painted screen changed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Change {
    /// Children of the root or the list appeared, left or moved.
    Structure(Id),
    Name(Id, String, String),
    Selected(Id),
    SelectionCleared,
    Focus(Id),
}

pub(super) fn changes(before: &[Node], after: &[Node]) -> Vec<Change> {
    let children = |nodes: &[Node], list: bool| -> Vec<Id> {
        (nodes.iter().map(|node| node.id))
            .filter(|id| matches!(id, Id::Row(_) | Id::Header(_)) == list)
            .collect()
    };
    let mut found = Vec::new();
    for (parent, list) in [(Id::Root, false), (Id::List, true)] {
        if children(before, list) != children(after, list) {
            found.push(Change::Structure(parent));
        }
    }
    for node in after {
        if let Some(old) = before.iter().find(|old| old.id == node.id)
            && old.name != node.name
        {
            found.push(Change::Name(node.id, old.name.clone(), node.name.clone()));
        }
    }
    let selected = |nodes: &[Node]| nodes.iter().find(|n| n.selected).map(|n| n.id);
    if selected(before) != selected(after) {
        found.push(selected(after).map_or(Change::SelectionCleared, Change::Selected));
    }
    let focused = |nodes: &[Node]| nodes.iter().find(|n| n.focused).map(|n| n.id);
    if let Some(id) = focused(after)
        && focused(before) != Some(id)
    {
        found.push(Change::Focus(id));
    }
    found
}

/// Raise UI Automation events. The caller must hold no borrow of the screen:
/// a listener may ask the provider about the element before this returns.
/// Focus is only announced while this window has the keyboard.
pub(super) fn raise(window: RawHwnd, changes: &[Change]) {
    if unsafe { !UiaClientsAreListening().as_bool() } {
        return;
    }
    let element = |id: Id| {
        provider(Element {
            window: window as isize,
            id,
        })
    };
    let event = |id: Id, event: UIA_EVENT_ID| {
        if let Ok(element) = element(id) {
            // Nothing can be done about a refused notification.
            let _ = unsafe { UiaRaiseAutomationEvent(&element, event) };
        }
    };
    for change in changes {
        match change {
            Change::Structure(id) => {
                if let Ok(element) = element(*id) {
                    let _ = unsafe {
                        UiaRaiseStructureChangedEvent(
                            &element,
                            StructureChangeType_ChildrenInvalidated,
                            std::ptr::null_mut(),
                            0,
                        )
                    };
                }
            }
            Change::Name(id, old, new) => {
                if let Ok(element) = element(*id) {
                    let _ = unsafe {
                        UiaRaiseAutomationPropertyChangedEvent(
                            &element,
                            UIA_NamePropertyId,
                            &VARIANT::from(old.as_str()),
                            &VARIANT::from(new.as_str()),
                        )
                    };
                }
            }
            Change::Selected(id) => event(*id, UIA_SelectionItem_ElementSelectedEventId),
            Change::SelectionCleared => event(Id::List, UIA_Selection_InvalidatedEventId),
            Change::Focus(id) => {
                if unsafe { GetFocus() } == window {
                    event(*id, UIA_AutomationFocusChangedEventId);
                }
            }
        }
    }
}

/// The window thread's side of one request.
pub(in super::super) fn handle(window: RawHwnd, screen: &Screen, request: isize) {
    // Only `send` below posts this signal, from this process, and it blocks
    // until this returns.
    let request = unsafe { &mut *(request as *mut Request) };
    let repaint = || unsafe {
        InvalidateRect(window, std::ptr::null(), 0);
        UpdateWindow(window);
    };
    match request {
        Request::Read(nodes) => {
            // Clients read many properties per element, so only flush a paint
            // that is already pending instead of drawing again each time.
            unsafe {
                UpdateWindow(window);
            }
            let scale = unsafe { GetDpiForWindow(window) }.max(96) as f64 / 96.0;
            let mut origin = POINT { x: 0, y: 0 };
            unsafe {
                ClientToScreen(window, &mut origin);
            }
            *nodes = screen
                .nodes()
                .into_iter()
                .map(|node| {
                    let rect = node.bounds.map_or_else(UiaRect::default, |b| UiaRect {
                        left: origin.x as f64 + b.0 as f64 * scale,
                        top: origin.y as f64 + b.1 as f64 * scale,
                        width: (b.2 - b.0) as f64 * scale,
                        height: (b.3 - b.1) as f64 * scale,
                    });
                    (node, rect)
                })
                .collect();
        }
        Request::Act(action, done) => {
            // Act on what is current, not on what was painted earlier.
            repaint();
            *done = screen.act(*action);
            repaint();
        }
    }
}

fn unavailable() -> Error {
    Error::from_hresult(HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32))
}

fn send(window: isize, mut request: Request) -> Result<Request> {
    let answered =
        unsafe { SendMessageW(window as RawHwnd, SIGNAL, 0, (&raw mut request) as isize) };
    if answered == 1 {
        Ok(request)
    } else {
        Err(unavailable())
    }
}

fn integers(values: &[i32]) -> Result<*mut SAFEARRAY> {
    unsafe {
        let array = SafeArrayCreateVector(VT_I4, 0, values.len() as u32);
        if array.is_null() {
            return Err(Error::from_hresult(HRESULT(0x8007000Eu32 as i32)));
        }
        for (index, value) in values.iter().enumerate() {
            SafeArrayPutElement(array, &(index as i32), (value as *const i32).cast())?;
        }
        Ok(array)
    }
}

fn provider(element: Element) -> Result<IRawElementProviderSimple> {
    let provider: IRawElementProviderSimple = element.into();
    nulls::clear_outputs(&provider)?;
    Ok(provider)
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    ISelectionProvider,
    ISelectionItemProvider,
    IInvokeProvider
)]
struct Element {
    window: isize,
    id: Id,
}

impl Element {
    fn at(&self, id: Id) -> Element {
        Element {
            window: self.window,
            id,
        }
    }
    fn simple(&self, id: Id) -> Result<IRawElementProviderSimple> {
        provider(self.at(id))
    }
    fn fragment(&self, id: Id) -> Result<IRawElementProviderFragment> {
        self.simple(id)?.cast()
    }
    fn nodes(&self) -> Result<Vec<(Node, UiaRect)>> {
        match send(self.window, Request::Read(Vec::new()))? {
            Request::Read(nodes) => Ok(nodes),
            Request::Act(..) => Err(unavailable()),
        }
    }
    fn node(&self) -> Result<(Node, UiaRect)> {
        self.nodes()?
            .into_iter()
            .find(|(node, _)| node.id == self.id)
            .ok_or_else(unavailable)
    }
    fn act(&self, action: Action) -> Result<()> {
        match send(self.window, Request::Act(action, false))? {
            Request::Act(_, true) => Ok(()),
            _ => Err(unavailable()),
        }
    }
    fn serial(&self) -> Result<u32> {
        match self.id {
            Id::Row(serial) => Ok(serial),
            _ => Err(unavailable()),
        }
    }
}

/// A root provider for checks that call the COM interfaces directly.
pub(super) fn root_provider(window: RawHwnd) -> Result<IRawElementProviderSimple> {
    provider(Element {
        window: window as isize,
        id: Id::Root,
    })
}

/// Answer `WM_GETOBJECT`, or release the window's providers with `lp == None`.
pub(in super::super) fn provide(window: RawHwnd, request: Option<(usize, isize)>) -> isize {
    let hwnd = HWND(window);
    match request {
        Some((wp, lp)) if lp as i32 == UiaRootObjectId => {
            let Ok(root) = root_provider(window) else {
                return 0;
            };
            unsafe { UiaReturnRawElementProvider(hwnd, WPARAM(wp), LPARAM(lp), &root).0 }
        }
        Some(_) => 0,
        None => unsafe { UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None).0 },
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }
    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let element = self.simple(self.id)?;
        match (self.id, pattern) {
            (Id::List, UIA_SelectionPatternId) => element.cast::<ISelectionProvider>()?.cast(),
            (Id::Row(_), UIA_SelectionItemPatternId) => {
                element.cast::<ISelectionItemProvider>()?.cast()
            }
            (Id::Row(_) | Id::Header(_) | Id::Refresh | Id::Back, UIA_InvokePatternId) => {
                element.cast::<IInvokeProvider>()?.cast()
            }
            _ => Err(Error::empty()),
        }
    }
    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if self.id == Id::Root {
            return Ok(VARIANT::default());
        }
        let (node, _) = self.node()?;
        let kind = match self.id {
            Id::List => UIA_ListControlTypeId,
            Id::Row(_) => UIA_ListItemControlTypeId,
            Id::Header(_) | Id::Refresh | Id::Back => UIA_ButtonControlTypeId,
            Id::Text(_) | Id::Root => UIA_TextControlTypeId,
        };
        let focusable = !matches!(self.id, Id::Text(_));
        Ok(match property {
            UIA_ControlTypePropertyId => VARIANT::from(kind.0),
            UIA_NamePropertyId => VARIANT::from(node.name.as_str()),
            UIA_HelpTextPropertyId => VARIANT::from(node.help.as_str()),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(focusable),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(node.focused),
            UIA_IsOffscreenPropertyId => VARIANT::from(node.bounds.is_none()),
            UIA_IsEnabledPropertyId
            | UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        if self.id == Id::Root {
            unsafe { UiaHostProviderFromHwnd(HWND(self.window as *mut _)) }
        } else {
            Err(Error::empty())
        }
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        // The root's parent and siblings belong to the host window. Answer
        // without a message: this is asked while the window is still handling
        // the automation request that created the provider.
        if self.id == Id::Root
            && !matches!(
                direction,
                NavigateDirection_FirstChild | NavigateDirection_LastChild
            )
        {
            return Err(Error::empty());
        }
        let nodes = self.nodes()?;
        let in_list = |id: Id| matches!(id, Id::Row(_) | Id::Header(_));
        let children = |parent: Id| -> Vec<Id> {
            nodes
                .iter()
                .map(|(node, _)| node.id)
                .filter(|&id| match parent {
                    Id::Root => !in_list(id),
                    Id::List => in_list(id),
                    _ => false,
                })
                .collect()
        };
        if self.id != Id::Root && !nodes.iter().any(|(node, _)| node.id == self.id) {
            return Err(unavailable());
        }
        let parent = match self.id {
            Id::Root => None,
            Id::Row(_) | Id::Header(_) => Some(Id::List),
            _ => Some(Id::Root),
        };
        let sibling = |step: isize| {
            let all = children(parent?);
            let at = all.iter().position(|&id| id == self.id)?;
            all.get(at.checked_add_signed(step)?).copied()
        };
        let target = match direction {
            NavigateDirection_Parent => parent,
            NavigateDirection_NextSibling => sibling(1),
            NavigateDirection_PreviousSibling => sibling(-1),
            NavigateDirection_FirstChild => children(self.id).first().copied(),
            NavigateDirection_LastChild => children(self.id).last().copied(),
            _ => None,
        };
        target.map_or_else(|| Err(Error::empty()), |id| self.fragment(id))
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let (kind, n) = match self.id {
            Id::Root => return Err(Error::empty()),
            Id::List => (1, 0),
            Id::Row(serial) => (2, serial as i32),
            Id::Refresh => (3, 0),
            Id::Back => (4, 0),
            Id::Text(n) => (5, n as i32),
            Id::Header(serial) => (6, serial as i32),
        };
        integers(&[UiaAppendRuntimeId as i32, kind, n])
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        if self.id == Id::Root {
            return Ok(UiaRect::default());
        }
        Ok(self.node()?.1)
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        self.act(Action::Focus(self.id))
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        self.simple(Id::Root)?.cast()
    }
}

impl IRawElementProviderFragmentRoot_Impl for Element_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        self.nodes()?
            .iter()
            .rev()
            .find(|(_, r)| {
                x >= r.left && x < r.left + r.width && y >= r.top && y < r.top + r.height
            })
            .map_or_else(|| Err(Error::empty()), |(node, _)| self.fragment(node.id))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        self.nodes()?
            .iter()
            .find(|(node, _)| node.focused)
            .map_or_else(|| Err(Error::empty()), |(node, _)| self.fragment(node.id))
    }
}

impl ISelectionProvider_Impl for Element_Impl {
    fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
        let selected: Vec<IUnknown> = self
            .nodes()?
            .iter()
            .filter(|(node, _)| node.selected)
            .map(|(node, _)| self.simple(node.id)?.cast())
            .collect::<Result<_>>()?;
        unsafe {
            let array = SafeArrayCreateVector(VT_UNKNOWN, 0, selected.len() as u32);
            if array.is_null() {
                return Err(Error::from_hresult(HRESULT(0x8007000Eu32 as i32)));
            }
            for (index, element) in selected.iter().enumerate() {
                // The array takes its own reference to an interface element.
                SafeArrayPutElement(array, &(index as i32), element.as_raw())?;
            }
            Ok(array)
        }
    }
    fn CanSelectMultiple(&self) -> Result<BOOL> {
        Ok(false.into())
    }
    fn IsSelectionRequired(&self) -> Result<BOOL> {
        Ok(false.into())
    }
}

fn invalid() -> Error {
    Error::from_hresult(HRESULT(UIA_E_INVALIDOPERATION as i32))
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.act(Action::Select(self.serial()?))
    }
    fn AddToSelection(&self) -> Result<()> {
        // Single selection: only adding to an empty selection is possible.
        let nodes = self.nodes()?;
        let me = nodes
            .iter()
            .find(|(node, _)| node.id == self.id)
            .ok_or_else(unavailable)?;
        if me.0.selected {
            Ok(())
        } else if nodes.iter().any(|(node, _)| node.selected) {
            Err(invalid())
        } else {
            self.act(Action::Select(self.serial()?))
        }
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        if self.node()?.0.selected {
            Err(invalid())
        } else {
            Ok(())
        }
    }
    fn IsSelected(&self) -> Result<BOOL> {
        Ok(self.node()?.0.selected.into())
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        self.node()?;
        self.simple(Id::List)
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.act(Action::Invoke(self.id))
    }
}

/// Wine marshals the provider from the window thread's apartment.
pub(super) struct Apartment;

impl Apartment {
    pub(super) fn enter() -> Self {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .expect("window thread apartment");
        Self
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { windows::Win32::System::Com::CoUninitialize() }
    }
}
