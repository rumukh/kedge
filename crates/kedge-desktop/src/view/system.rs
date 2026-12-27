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
};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HWND},
    Graphics::Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
    System::{
        Registry::{HKEY_CLASSES_ROOT, RRF_RT_ANY, RegGetValueW},
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentThread, SetPriorityClass,
            SetThreadPriority, THREAD_PRIORITY_HIGHEST,
        },
    },
    UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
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

/// Tells the user why there's no window. Waits until the user has seen it.
pub fn show_problem(problem: &str) {
    let (text, title) = (wide(problem), wide("Kedge"));
    unsafe { MessageBoxW(ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_ICONERROR) };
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
}
