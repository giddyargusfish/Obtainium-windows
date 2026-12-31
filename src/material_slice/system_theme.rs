//! Theme-signal probe for the offline fixture. This does not change Windows
//! settings, create a UI control, or alter the production app.
use super::Brightness;
use std::{
    marker::PhantomData,
    rc::Rc,
    sync::{Arc, Mutex},
};
use windows::{
    Foundation::TypedEventHandler,
    UI::ViewManagement::{UIColorType, UISettings},
    Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize},
    core::{IInspectable, Result},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub(super) const THEME_SIGNAL: u32 = WM_APP + 61;

// The message carries no pointer, color or action. On receipt the UI thread
// reads the current color; coalescing multiple notifications is harmless.
#[derive(Clone)]
struct Delivery(Arc<Mutex<Option<usize>>>);
impl Delivery {
    fn new(window: HWND) -> Self {
        Self(Arc::new(Mutex::new(Some(window as usize))))
    }
    fn signal(&self) {
        if let Ok(window) = self.0.lock()
            && let Some(window) = *window
        {
            unsafe {
                PostMessageW(window as HWND, THEME_SIGNAL, 0, 0);
            }
        }
    }
    fn detach(&self) {
        // Recovery is safe: detaching can only remove the destination.
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = None;
    }
}

struct Apartment(PhantomData<Rc<()>>);
impl Apartment {
    fn enter_ui_thread() -> Result<Self> {
        unsafe {
            RoInitialize(RO_INIT_SINGLETHREADED)?;
        }
        Ok(Self(PhantomData))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // Every successful RoInitialize, including S_FALSE, is balanced on
        // the same thread. This must drop after all the projected objects.
        unsafe {
            RoUninitialize();
        }
    }
}

pub(super) struct ThemeWatch {
    settings: UISettings,
    subscription: i64,
    delivery: Delivery,
    _apartment: Apartment,
}
impl ThemeWatch {
    /// The returned owner must be dropped before the HWND is destroyed.
    pub(super) fn attach(window: HWND) -> Result<Self> {
        let apartment = Apartment::enter_ui_thread()?;
        let settings = UISettings::new()?;
        let delivery = Delivery::new(window);
        let output = delivery.clone();
        let handler = TypedEventHandler::<UISettings, IInspectable>::new(move |_, _| {
            output.signal();
            Ok(())
        });
        let subscription = settings.ColorValuesChanged(&handler)?;
        Ok(Self {
            settings,
            subscription,
            delivery,
            _apartment: apartment,
        })
    }

    pub(super) fn read(&self) -> Result<Brightness> {
        let foreground = self.settings.GetColorValue(UIColorType::Foreground)?;
        Ok(classify_foreground(
            foreground.R,
            foreground.G,
            foreground.B,
        ))
    }
}
impl Drop for ThemeWatch {
    fn drop(&mut self) {
        self.delivery.detach();
        // Even if WinRT cannot revoke, the in-flight callback has no HWND
        // after detach and cannot post to a destroyed or reused window.
        let _ = self.settings.RemoveColorValuesChanged(self.subscription);
    }
}

// Microsoft's documented Win32 foreground color test. A light foreground
// means the system is drawing on a dark background. Integer math is exact.
fn classify_foreground(red: u8, green: u8, blue: u8) -> Brightness {
    let weighted = 2 * u16::from(red) + 5 * u16::from(green) + u16::from(blue);
    if weighted > 8 * 128 {
        Brightness::Dark
    } else {
        Brightness::Light
    }
}

#[test]
fn system_theme_classifies_foreground_with_documented_boundary() {
    assert_eq!(classify_foreground(0, 0, 0), Brightness::Light);
    assert_eq!(classify_foreground(128, 128, 128), Brightness::Light);
    assert_eq!(classify_foreground(128, 129, 128), Brightness::Dark);
    assert_eq!(classify_foreground(255, 255, 255), Brightness::Dark);
}

#[test]
#[ignore = "requires a disposable GUI session with the UISettings WinRT implementation"]
fn system_theme_reads_and_listens_without_changing_os_settings() {
    use windows_sys::Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{CreateWindowExW, MSG, PM_REMOVE, PeekMessageW, WS_POPUP},
    };

    let window = unsafe {
        CreateWindowExW(
            0,
            super::wide("STATIC").as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    let _window = super::Window(window);
    let watch =
        ThemeWatch::attach(window).expect("UISettings activation or notification registration");
    let system = watch.read().expect("UISettings foreground read");
    eprintln!("UISettings foreground indicates {system:?}");

    // Exercise the endpoint from another thread without changing a real
    // setting. This proves window-thread delivery, not that Windows emitted
    // the ColorValuesChanged event in this run.
    let callback = watch.delivery.clone();
    let detached = watch.delivery.clone();
    std::thread::spawn(move || callback.signal())
        .join()
        .unwrap();
    let mut message = MSG::default();
    assert_ne!(
        unsafe { PeekMessageW(&mut message, window, THEME_SIGNAL, THEME_SIGNAL, PM_REMOVE) },
        0
    );
    assert_eq!(message.message, THEME_SIGNAL);
    drop(watch);
    std::thread::spawn(move || detached.signal())
        .join()
        .unwrap();
    assert_eq!(
        unsafe { PeekMessageW(&mut message, window, THEME_SIGNAL, THEME_SIGNAL, PM_REMOVE) },
        0
    );
}
