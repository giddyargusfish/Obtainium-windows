//! Wine 11 reads some "no element" out parameters without initializing them,
//! and `windows-rs` leaves them untouched when a method answers "nothing".
//! That crashed inside `uiautomationcore` on the first provider. These thunks
//! clear the pointer and then call the generated method.
use std::{ffi::c_void, ptr::null_mut, sync::OnceLock};
use windows::{
    Win32::UI::Accessibility::*,
    core::{HRESULT, Interface, Result},
};

type Out = *mut *mut c_void;

static SIMPLE: OnceLock<[IRawElementProviderSimple_Vtbl; 2]> = OnceLock::new();
static FRAGMENT: OnceLock<[IRawElementProviderFragment_Vtbl; 2]> = OnceLock::new();
static ROOT: OnceLock<[IRawElementProviderFragmentRoot_Vtbl; 2]> = OnceLock::new();

/// Each pair is `[generated, patched]`.
macro_rules! thunk {
    ($name:ident, $table:ident, $method:ident $(, $arg:ident: $kind:ty)*) => {
        unsafe extern "system" fn $name(this: *mut c_void $(, $arg: $kind)*, out: Out) -> HRESULT {
            unsafe {
                out.write(null_mut());
                // Installed before any interface can reach this function.
                let original = &$table.get().expect("installed table")[0];
                (original.$method)(this $(, $arg)*, out)
            }
        }
    };
}

thunk!(pattern, SIMPLE, GetPatternProvider, id: UIA_PATTERN_ID);
thunk!(host, SIMPLE, HostRawElementProvider);
thunk!(navigate, FRAGMENT, Navigate, direction: NavigateDirection);
thunk!(point, ROOT, ElementProviderFromPoint, x: f64, y: f64);
thunk!(focus, ROOT, GetFocus);

/// Point one interface of a freshly made object at the patched table.
unsafe fn repoint<V>(
    interface: *mut c_void,
    store: &'static OnceLock<[V; 2]>,
    patch: impl FnOnce(&mut V),
) {
    let slot = interface.cast::<*const V>();
    unsafe {
        let tables = store.get_or_init(|| {
            // A vtable is a plain record of function pointers.
            let generated = std::ptr::read(*slot);
            let mut patched = std::ptr::read(*slot);
            patch(&mut patched);
            [generated, patched]
        });
        slot.write(&tables[1]);
    }
}

/// Call once on a new provider object, before handing it out.
pub(super) fn clear_outputs(element: &IRawElementProviderSimple) -> Result<()> {
    let fragment: IRawElementProviderFragment = element.cast()?;
    let root: IRawElementProviderFragmentRoot = element.cast()?;
    // The object is new and not yet shared, so its table slots can be set.
    unsafe {
        repoint(element.as_raw(), &SIMPLE, |table| {
            table.GetPatternProvider = pattern;
            table.HostRawElementProvider = host;
        });
        repoint(fragment.as_raw(), &FRAGMENT, |table| {
            table.Navigate = navigate
        });
        repoint(root.as_raw(), &ROOT, |table| {
            table.ElementProviderFromPoint = point;
            table.GetFocus = focus;
        });
    }
    Ok(())
}
