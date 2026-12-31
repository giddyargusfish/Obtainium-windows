//! Two checks of the provider, on their own MTA thread while the window thread
//! keeps dispatching. A real UI Automation client reads the tree. Wine 11's
//! client cannot use patterns, set focus or read selection (all E_NOTIMPL), so
//! actions call the provider's own COM interfaces, the ones UI Automation
//! would call. Library changes go through a fixture-only window message.
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, SAFEARRAY,
            },
            Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetUBound},
            Variant::{VT_BOOL, VT_BSTR},
        },
        UI::Accessibility::*,
    },
    core::{Interface, Result},
};
use windows_sys::Win32::{Foundation::HWND as RawHwnd, UI::WindowsAndMessaging::SendMessageW};

pub(super) const WIDE: usize = 0;
pub(super) const NARROW: usize = 1;
pub(super) const EMPTY: usize = 2;
pub(super) const DEMO: usize = 3;
pub(super) const MANY: usize = 4;
pub(super) const GROUPED: usize = 5;

pub(super) fn inspect(handle: usize) -> Result<()> {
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
        run(handle)
    }
}

/// Counts what a subscribed client is told.
#[windows::core::implement(IUIAutomationEventHandler, IUIAutomationFocusChangedEventHandler)]
struct Heard(Arc<AtomicU32>);

impl IUIAutomationEventHandler_Impl for Heard_Impl {
    fn HandleAutomationEvent(
        &self,
        _: windows::core::Ref<IUIAutomationElement>,
        _: UIA_EVENT_ID,
    ) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl IUIAutomationFocusChangedEventHandler_Impl for Heard_Impl {
    fn HandleFocusChangedEvent(&self, _: windows::core::Ref<IUIAutomationElement>) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Events arrive on another thread some time after the change that caused them.
fn arrives(count: &AtomicU32) -> bool {
    (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(30));
        count.load(Ordering::SeqCst) > 0
    })
}

/// What a client reads from one element.
struct Seen {
    element: IUIAutomationElement,
    kind: UIA_CONTROLTYPE_ID,
    name: String,
}

struct Client {
    uia: IUIAutomation,
    root: IUIAutomationElement,
}

impl Client {
    /// Every element under the window. Wine 11 has no property conditions, so
    /// callers filter this list themselves.
    fn all(&self) -> Result<Vec<Seen>> {
        unsafe {
            let any = self.uia.CreateTrueCondition()?;
            let list = self.root.FindAll(TreeScope_Descendants, &any)?;
            (0..list.Length()?)
                .map(|i| {
                    let element = list.GetElement(i)?;
                    Ok(Seen {
                        kind: element.CurrentControlType()?,
                        name: element.CurrentName()?.to_string(),
                        element,
                    })
                })
                .collect()
        }
    }
    fn of(&self, kind: UIA_CONTROLTYPE_ID) -> Result<Vec<Seen>> {
        Ok(self.all()?.into_iter().filter(|e| e.kind == kind).collect())
    }
    fn names(&self, kind: UIA_CONTROLTYPE_ID) -> Result<Vec<String>> {
        Ok(self.of(kind)?.into_iter().map(|e| e.name).collect())
    }
    fn says(&self, want: &str) -> Result<bool> {
        Ok(self.names(UIA_TextControlTypeId)?.iter().any(|t| t == want))
    }
}

/// `CurrentHelpText` and friends are stubs in Wine 11; this getter works.
fn text_property(element: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Result<String> {
    unsafe {
        let value = element.GetCurrentPropertyValueEx(id, true)?;
        let data = &value.Anonymous.Anonymous;
        assert_eq!(data.vt, VT_BSTR);
        Ok(data.Anonymous.bstrVal.to_string())
    }
}

fn flag(element: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Result<bool> {
    unsafe {
        let value = element.GetCurrentPropertyValueEx(id, true)?;
        let data = &value.Anonymous.Anonymous;
        assert_eq!(data.vt, VT_BOOL);
        Ok(data.Anonymous.boolVal.as_bool())
    }
}

/// The provider's own tree, as UI Automation would walk it.
fn children(parent: &IRawElementProviderFragment) -> Vec<IRawElementProviderFragment> {
    let mut found = Vec::new();
    let mut next = unsafe { parent.Navigate(NavigateDirection_FirstChild) };
    while let Ok(child) = next {
        next = unsafe { child.Navigate(NavigateDirection_NextSibling) };
        found.push(child);
        assert!(found.len() < 100, "sibling chain does not end");
    }
    found
}

fn name(element: &IRawElementProviderFragment) -> Result<String> {
    unsafe {
        let simple: IRawElementProviderSimple = element.cast()?;
        let value = simple.GetPropertyValue(UIA_NamePropertyId)?;
        let data = &value.Anonymous.Anonymous;
        assert_eq!(data.vt, VT_BSTR);
        Ok(data.Anonymous.bstrVal.to_string())
    }
}

fn pattern<T: Interface>(element: &IRawElementProviderFragment, id: UIA_PATTERN_ID) -> Result<T> {
    unsafe {
        element
            .cast::<IRawElementProviderSimple>()?
            .GetPatternProvider(id)?
            .cast()
    }
}

fn item(element: &IRawElementProviderFragment) -> Result<ISelectionItemProvider> {
    pattern(element, UIA_SelectionItemPatternId)
}

fn invoke(element: &IRawElementProviderFragment) -> Result<()> {
    unsafe { pattern::<IInvokeProvider>(element, UIA_InvokePatternId)?.Invoke() }
}

fn runtime_id(element: &IRawElementProviderFragment) -> Result<Vec<i32>> {
    unsafe {
        let array: *mut SAFEARRAY = element.GetRuntimeId()?;
        let upper = SafeArrayGetUBound(array, 1)?;
        let values = (0..=upper)
            .map(|i| {
                let mut value = 0i32;
                SafeArrayGetElement(array, &i, (&raw mut value).cast())?;
                Ok(value)
            })
            .collect();
        SafeArrayDestroy(array)?;
        values
    }
}

fn selected_count(list: &IRawElementProviderFragment) -> Result<i32> {
    unsafe {
        let selection: ISelectionProvider = pattern(list, UIA_SelectionPatternId)?;
        assert!(!selection.CanSelectMultiple()?.as_bool());
        let array = selection.GetSelection()?;
        let count = SafeArrayGetUBound(array, 1)? + 1;
        SafeArrayDestroy(array)?;
        Ok(count)
    }
}

unsafe fn run(handle: usize) -> Result<()> {
    let preset = |which: usize| unsafe {
        SendMessageW(handle as RawHwnd, super::PRESET_SIGNAL, which, 0);
    };
    let uia: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
    let root = unsafe { uia.ElementFromHandle(HWND(handle as *mut _))? };
    let client = Client { uia, root };
    let provider: IRawElementProviderFragment =
        super::a11y::root_provider(handle as RawHwnd)?.cast()?;
    let list = || -> IRawElementProviderFragment { children(&provider).remove(0) };
    let rows = || children(&list());
    let button = |want: &str| {
        children(&provider)
            .into_iter()
            .find(|e| name(e).is_ok_and(|n| n == want))
    };

    preset(EMPTY);
    preset(DEMO);
    preset(WIDE);
    // What a real client sees.
    assert_eq!(client.of(UIA_ListControlTypeId)?.len(), 1);
    let listed = client.of(UIA_ListItemControlTypeId)?;
    assert_eq!(
        client.names(UIA_ListItemControlTypeId)?,
        [
            "Demo Notes, Latest: Not checked",
            "Demo Notes, Latest: Not checked",
            "Demo Paint, Latest: Not checked"
        ]
    );
    // Same-named rows stay distinguishable.
    let help = |i: usize| text_property(&listed[i].element, UIA_HelpTextPropertyId);
    assert_eq!(help(0)?, "fixture/demo-notes");
    assert_eq!(help(1)?, "fixture/demo-notes-fork");
    let bounds = unsafe { listed[1].element.CurrentBoundingRectangle()? };
    assert!(bounds.right > bounds.left && bounds.bottom > bounds.top);
    assert!(client.of(UIA_ButtonControlTypeId)?.is_empty());

    // Selection, invoke and focus on the provider; results read by the client.
    assert_eq!(selected_count(&list())?, 0);
    let row = rows();
    assert_eq!(row.len(), 3);
    unsafe {
        item(&row[1])?.Select()?;
        assert!(item(&row[1])?.IsSelected()?.as_bool());
        assert!(!item(&row[0])?.IsSelected()?.as_bool());
        assert!(item(&row[0])?.AddToSelection().is_err());
    }
    assert_eq!(selected_count(&list())?, 1);
    assert!(client.says("Recorded version: v2.0.0")?);
    assert_eq!(client.names(UIA_ButtonControlTypeId)?, ["Refresh"]);
    invoke(&button("Refresh").expect("Refresh provider"))?;
    assert!(client.says("Latest: Checking")?);
    assert_eq!(name(&row[1])?, "Demo Notes, Latest: Checking");
    unsafe { row[0].SetFocus()? };
    let focused = client.of(UIA_ListItemControlTypeId)?;
    assert!(flag(&focused[0].element, UIA_HasKeyboardFocusPropertyId)?);
    assert!(!flag(&focused[1].element, UIA_HasKeyboardFocusPropertyId)?);
    let root_provider: IRawElementProviderFragmentRoot = provider.cast()?;
    assert_eq!(
        runtime_id(&unsafe { root_provider.GetFocus()? })?,
        runtime_id(&row[0])?
    );
    assert!(client.says("Recorded version: v9.8.6")?);

    // A provider kept from before a source left stays dead when it returns.
    let kept = row[0].clone();
    let old_id = runtime_id(&kept)?;
    preset(EMPTY);
    assert!(client.of(UIA_ListItemControlTypeId)?.is_empty());
    preset(DEMO);
    assert!(item(&kept).and_then(|p| unsafe { p.Select() }).is_err());
    assert!(name(&kept).is_err());
    assert_eq!(selected_count(&list())?, 0);
    assert_ne!(runtime_id(&rows()[0])?, old_id);

    // Rows scrolled out of view say so, and selecting one brings it in.
    preset(MANY);
    let offscreen = |i: usize| -> Result<bool> {
        let all = client.of(UIA_ListItemControlTypeId)?;
        assert_eq!(all.len(), 12);
        flag(&all[i].element, UIA_IsOffscreenPropertyId)
    };
    assert!(!offscreen(0)?);
    assert!(offscreen(11)?);
    unsafe { item(&rows()[11])?.Select()? };
    assert!(!offscreen(11)?);
    assert!(offscreen(0)?);

    preset(DEMO);
    preset(NARROW);
    invoke(&rows()[1])?;
    assert!(client.of(UIA_ListControlTypeId)?.is_empty());
    assert!(client.says("Recorded version: v2.0.0")?);
    assert_eq!(client.names(UIA_ButtonControlTypeId)?, ["Back", "Refresh"]);
    invoke(&button("Back").expect("Back provider"))?;
    assert_eq!(client.of(UIA_ListItemControlTypeId)?.len(), 3);
    assert!(client.of(UIA_ButtonControlTypeId)?.is_empty());
    preset(WIDE);

    // A subscribed client is told when the selection changes.
    let selections = Arc::new(AtomicU32::new(0));
    let handler: IUIAutomationEventHandler = Heard(selections.clone()).into();
    unsafe {
        client.uia.AddAutomationEventHandler(
            UIA_SelectionItem_ElementSelectedEventId,
            &client.root,
            TreeScope_Subtree,
            None,
            &handler,
        )?;
        item(&rows()[2])?.Select()?;
    }
    assert!(arrives(&selections), "no selection event");
    let focus = Arc::new(AtomicU32::new(0));
    let handler: IUIAutomationFocusChangedEventHandler = Heard(focus.clone()).into();
    unsafe {
        client.uia.AddFocusChangedEventHandler(None, &handler)?;
        rows()[0].SetFocus()?;
    }
    assert!(arrives(&focus), "no focus event");
    unsafe { client.uia.RemoveAllEventHandlers()? };
    preset(DEMO);

    // Category headers are buttons inside the list, and say their state.
    preset(GROUPED);
    let art = "Art (1), expanded";
    assert_eq!(client.names(UIA_ButtonControlTypeId)?[0], art);
    assert_eq!(client.of(UIA_ListItemControlTypeId)?.len(), 4);
    let entries = rows();
    assert_eq!(entries.len(), 7);
    // A twice-listed source has two elements; only one can be selected.
    assert_ne!(runtime_id(&entries[1])?, runtime_id(&entries[3])?);
    unsafe { item(&entries[3])?.Select()? };
    assert_eq!(selected_count(&list())?, 1);
    assert!(unsafe { item(&entries[3])?.IsSelected()?.as_bool() });
    assert!(unsafe { !item(&entries[1])?.IsSelected()?.as_bool() });
    let hidden = entries[1].clone();
    invoke(&entries[0])?;
    assert_eq!(name(&rows()[0])?, "Art (1), collapsed");
    assert_eq!(client.of(UIA_ListItemControlTypeId)?.len(), 3);
    assert!(name(&hidden).is_err());
    invoke(&rows()[0])?;
    assert!(name(&hidden).is_err(), "a reopened row is a new element");
    assert_eq!(client.of(UIA_ListItemControlTypeId)?.len(), 4);
    preset(DEMO);
    Ok(())
}
