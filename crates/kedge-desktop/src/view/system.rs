//! What GPUI has no way for on Windows.

// Every call gets valid pointers to local values, or none at all.
#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    iter,
    os::windows::ffi::OsStrExt as _,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
    time::Duration,
};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::HMODULE,
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_HARDWARE,
        Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
        },
        DirectManipulation::{DirectManipulationManager, IDirectManipulationManager},
    },
    System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage},
    UI::Accessibility::{
        AutomationIdentifierType_Property, ControlType_Property_GUID, UiaLookupId,
    },
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, FILETIME, HWND},
    Graphics::Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
    System::{
        Registry::{HKEY_CLASSES_ROOT, RRF_RT_ANY, RegGetValueW},
        SystemInformation::GetSystemTimePreciseAsFileTime,
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentThread, GetProcessTimes,
            INFINITE, SetPriorityClass, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
        },
    },
    UI::WindowsAndMessaging::{
        GetCaretBlinkTime, MB_ICONERROR, MessageBoxW, SPI_GETCARETTIMEOUT, SystemParametersInfoW,
    },
};

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(iter::once(0)).collect()
}

/// Whether a program has registered itself for links that start with this.
pub fn is_registered(scheme: &str) -> bool {
    let (key, value) = (wide(scheme), wide("URL Protocol"));
    let found = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_ANY,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    found == ERROR_SUCCESS
}

/// How fast the cursor blinks, and after which time without a key it stops, as the user wants it
/// everywhere in Windows. Without the first, it doesn't blink. Without the second, it never stops.
pub fn caret() -> (Option<Duration>, Option<Duration>) {
    let known =
        |time: u32| (time != 0 && time != INFINITE).then(|| Duration::from_millis(time.into()));
    let mut timeout = 0_u32;
    let blink = unsafe { GetCaretBlinkTime() };
    let place = (&raw mut timeout).cast();
    unsafe { SystemParametersInfoW(SPI_GETCARETTIMEOUT, 0, place, 0) };
    (known(blink), known(timeout))
}

/// Tells the user why there's no window. Waits until the user has seen it.
pub fn show_problem(problem: &str) {
    let (text, title) = (wide(problem), wide("Kedge"));
    unsafe { MessageBoxW(ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR) };
}

/// How long this process has been running. `None` if Windows doesn't say it.
pub fn running_for() -> Option<Duration> {
    let mut times = [FILETIME::default(); 4];
    let [created, ended, kernel, user] = &mut times;
    let is_known = unsafe { GetProcessTimes(GetCurrentProcess(), created, ended, kernel, user) };
    let mut now = FILETIME::default();
    unsafe { GetSystemTimePreciseAsFileTime(&mut now) };
    let ticks =
        |time: &FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    let ticks = ticks(&now).checked_sub(ticks(&times[0]))?;
    // They have 100 ns.
    (is_known != 0).then(|| Duration::from_nanos(ticks * 100))
}

/// Says in the log how far the start is.
pub fn mark_start(step: &str) {
    if let Some(time) = running_for() {
        tracing::debug!("start: {step} after {:.0} ms", time.as_secs_f64() * 1e3);
    }
}

/// GPUI needs some parts of Windows that take long to start, and it waits for them on the UI
/// thread, one after the other. This starts them at the same time on other threads.
///
/// The graphics driver takes longest by far. NVIDIA's checks its own signature in each process,
/// which are more than 100 MB. So call this first of all.
pub fn warm_up() {
    raise_priority();
    // Then all of these threads can use COM, and what they start stays.
    if unsafe { CoIncrementMTAUsage() }.is_err() {
        return;
    }
    for start in [start_driver, start_automation, start_manipulation] {
        let _ = thread::Builder::new().name("warm-up".into()).spawn(start);
    }
}

fn start_driver() {
    let mut device: Option<ID3D11Device> = None;
    let result = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            None,
        )
    };
    mark_start("driver");
    if result.is_ok() {
        // If nobody used it any more, Windows could unload it again.
        let _ = thread::Builder::new().spawn(move || {
            thread::sleep(Duration::from_secs(3));
            drop(device);
        });
    }
}

/// The first question starts everything that screen readers need.
fn start_automation() {
    unsafe {
        UiaLookupId(
            AutomationIdentifierType_Property,
            &ControlType_Property_GUID,
        )
    };
}

fn start_manipulation() {
    let manager: Result<IDirectManipulationManager, _> =
        unsafe { CoCreateInstance(&DirectManipulationManager, None, CLSCTX_INPROC_SERVER) };
    drop(manager);
}

/// Lets this program run before others, such as compilers. Without it, typing stalls for up to
/// half a second while they use all cores. Raising only the UI thread isn't enough, because it
/// waits for other threads now and then.
pub fn raise_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}

/// Gets finished frames onto the screen while keys keep arriving.
///
/// GPUI only presents them when Windows asks for that, and Windows does so when no other message
/// waits. So constant typing while a reply comes in could freeze the picture for seconds, see
/// <https://github.com/zed-industries/gpui/issues/126>. A request from another thread skips the
/// queue.
pub struct Painter {
    shared: Arc<Shared>,
    thread: Thread,
}

struct Shared {
    /// A number, because a pointer couldn't go to another thread.
    window: isize,
    is_wanted: AtomicBool,
    is_over: AtomicBool,
}

impl Painter {
    /// `None` if there's no thread or no window for it. Then it's a bit slower.
    pub fn of(window: &Window) -> Option<Self> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return None;
        };
        let shared = Arc::new(Shared {
            window: handle.hwnd.get(),
            is_wanted: AtomicBool::new(false),
            is_over: AtomicBool::new(false),
        });
        let painter = shared.clone();
        let thread = thread::Builder::new()
            .name("painter".into())
            .spawn(move || {
                // It only wakes up to pass on a request, so it never holds up other work.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
                painter.run();
            });
        let thread = thread.ok()?.thread().clone();
        Some(Self { shared, thread })
    }

    /// Something visible has changed.
    pub fn paint_soon(&self) {
        self.shared.is_wanted.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        // Nobody waits for it, because it may be waiting for this very thread to paint.
        self.shared.is_over.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

impl Shared {
    fn run(&self) {
        while !self.is_over.load(Ordering::Acquire) {
            if !self.is_wanted.swap(false, Ordering::AcqRel) {
                thread::park();
                continue;
            }
            // Returns once the window has painted, so requests can't pile up.
            let window = self.window as HWND;
            let flags = RDW_INVALIDATE | RDW_UPDATENOW;
            let is_there =
                unsafe { RedrawWindow(window, ptr::null(), ptr::null_mut(), flags) } != 0;
            if !is_there {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_knows_what_windows_can_open() {
        assert!(is_registered("https") || is_registered("http"));
        assert!(!is_registered("kedge-nobody-has-this"));
    }

    #[test]
    fn a_cursor_blinks_slowly() {
        let (blink, timeout) = caret();
        assert!(blink.is_none_or(|time| time >= Duration::from_millis(100)));
        assert!(timeout.is_none_or(|time| time >= Duration::from_millis(100)));
    }
}
