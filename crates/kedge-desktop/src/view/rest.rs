//! Lets the window rest while nothing happens.
//!
//! GPUI has a thread that waits for each refresh of the screen, and then asks Windows to paint the
//! window, whether or not anything has changed. That costs two to three percent of a core all day.
//! It's known, and the next version of GPUI only asks if there's something to paint, see
//! <https://github.com/zed-industries/gpui/issues/740>. Until there's a release with that, this
//! makes the thread sleep after a few quiet seconds. So it can go when GPUI is updated.
//!
//! The thread waits for the screen with Windows' `DwmFlush`. This program gets to that function
//! through a table with its address, and [`install`] puts [`flush`] there instead. If it isn't in
//! the table, everything stays as it is.
//!
//! Whatever the user does wakes the thread at once, because it reaches the window as a message, and
//! so does everything that goes through the [`Painter`](super::system::Painter). Something else can
//! change, too, for example after a timer. Then it's on the screen a quarter of a second later at
//! most.

// `replace` only reads and writes the tables of this very program, which Windows has checked and
// which stay where they are. Everything else gets handles and numbers that came from Windows.
#![allow(unsafe_code)]

use std::{
    ffi::{CStr, c_void},
    mem, ptr,
    sync::{
        OnceLock,
        atomic::{AtomicIsize, AtomicU64, Ordering},
    },
    thread::{self, Thread},
    time::Duration,
};

use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        Diagnostics::Debug::{IMAGE_DIRECTORY_ENTRY_IMPORT, IMAGE_NT_HEADERS64},
        LibraryLoader::GetModuleHandleW,
        Memory::{PAGE_READWRITE, VirtualProtect},
        SystemInformation::GetTickCount64,
        SystemServices::{IMAGE_DOS_HEADER, IMAGE_IMPORT_DESCRIPTOR},
    },
    UI::WindowsAndMessaging::{
        CallWindowProcW, GWLP_WNDPROC, SetWindowLongPtrW, WM_ERASEBKGND, WM_GETICON, WM_GETOBJECT,
        WM_GETTEXT, WM_GETTEXTLENGTH, WM_NCPAINT, WM_NULL, WM_PAINT, WNDPROC,
    },
};

/// After this, nothing is likely to happen soon. Until then, the cursor may still blink.
const CALM: Duration = Duration::from_secs(6);

/// How often the window looks for changes while it rests.
const PAUSE: Duration = Duration::from_millis(250);

/// When something has happened last, in milliseconds since Windows was started.
static LAST: AtomicU64 = AtomicU64::new(0);

/// GPUI's thread for the refreshes.
static THREAD: OnceLock<Thread> = OnceLock::new();

/// Windows' own function.
static FLUSH: OnceLock<Flush> = OnceLock::new();

/// Who got the messages of the window before.
static BEFORE: AtomicIsize = AtomicIsize::new(0);

type Flush = unsafe extern "system" fn() -> i32;

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

/// Something happens, so every refresh counts.
pub fn wake() {
    LAST.store(now(), Ordering::Release);
    if let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

/// Call this before GPUI starts.
pub fn install() {
    wake();
    if let Some(old) = replace(c"dwmapi.dll", c"DwmFlush", flush as *const c_void) {
        // It's the address of this function.
        let _ = FLUSH.set(unsafe { mem::transmute::<*const c_void, Flush>(old) });
    } else {
        tracing::warn!("the window can't rest");
    }
}

/// Waits for the next refresh, but longer if nothing happens.
unsafe extern "system" fn flush() -> i32 {
    THREAD.get_or_init(thread::current);
    let quiet = now().saturating_sub(LAST.load(Ordering::Acquire));
    if u128::from(quiet) >= CALM.as_millis() {
        thread::park_timeout(PAUSE);
    }
    // It's set right after `install` has put this into its place, and GPUI starts later.
    FLUSH.get().map_or(0, |flush| unsafe { flush() })
}

/// Puts another function in the place of one that this program gets from a library. Returns the old
/// one.
fn replace(library: &CStr, name: &CStr, new: *const c_void) -> Option<*const c_void> {
    unsafe {
        let base = GetModuleHandleW(ptr::null()).cast::<u8>().cast_const();
        let dos = base.cast::<IMAGE_DOS_HEADER>();
        let headers = base.offset((*dos).e_lfanew as isize);
        let headers = headers.cast::<IMAGE_NT_HEADERS64>().read_unaligned();
        let entry = usize::from(IMAGE_DIRECTORY_ENTRY_IMPORT);
        let libraries = headers.OptionalHeader.DataDirectory[entry].VirtualAddress;
        let mut at = base
            .add(libraries as usize)
            .cast::<IMAGE_IMPORT_DESCRIPTOR>();
        let mut old = None;
        while (*at).Name != 0 {
            let it = CStr::from_ptr(base.add((*at).Name as usize).cast());
            let mut names = base.add((*at).Anonymous.OriginalFirstThunk as usize);
            let mut slot = base.add((*at).FirstThunk as usize).cast_mut();
            while it.to_bytes().eq_ignore_ascii_case(library.to_bytes()) {
                let function = names.cast::<u64>().read();
                if function == 0 {
                    break;
                }
                // With the highest bit, it has only a number. A name comes after two other bytes.
                let is_it = function >> 63 == 0
                    && CStr::from_ptr(base.add(function as usize + 2).cast()) == name;
                if is_it {
                    old = old.or(put(slot.cast(), new));
                }
                names = names.add(size_of::<u64>());
                slot = slot.add(size_of::<u64>());
            }
            at = at.add(1);
        }
        old
    }
}

/// Writes an address into a table that's only for reading. Returns the one that was there.
unsafe fn put(slot: *mut *const c_void, new: *const c_void) -> Option<*const c_void> {
    let size = size_of::<*const c_void>();
    let mut protection = 0;
    unsafe {
        if VirtualProtect(slot.cast(), size, PAGE_READWRITE, &raw mut protection) == 0 {
            return None;
        }
        let old = slot.replace(new);
        VirtualProtect(slot.cast(), size, protection, &raw mut protection);
        Some(old)
    }
}

/// From now on, everything that happens to this window wakes the thread.
pub fn watch(window: &Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let handler = hear as *const c_void as isize;
    let before = unsafe { SetWindowLongPtrW(handle.hwnd.get() as HWND, GWLP_WNDPROC, handler) };
    // All windows of GPUI have the same.
    if before != 0 && before != handler {
        BEFORE.store(before, Ordering::Release);
    }
}

unsafe extern "system" fn hear(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // These paint, or they come from programs that want to know something about every window.
    let is_nothing = matches!(
        message,
        WM_PAINT
            | WM_NCPAINT
            | WM_ERASEBKGND
            | WM_NULL
            | WM_GETTEXT
            | WM_GETTEXTLENGTH
            | WM_GETICON
            | WM_GETOBJECT
    );
    if !is_nothing {
        wake();
    }
    unsafe {
        // It's what `SetWindowLongPtrW` has returned, and that's what Windows wants to have here.
        let before = mem::transmute::<isize, WNDPROC>(BEFORE.load(Ordering::Acquire));
        CallWindowProcW(before, window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn seven() -> u64 {
        7
    }

    /// With one that only this module uses.
    #[test]
    fn a_function_of_windows_can_be_replaced() {
        let new = seven as *const c_void;
        let old = replace(c"KERNEL32.dll", c"GetTickCount64", new);
        assert_eq!(now(), 7);
        assert_eq!(
            replace(c"kernel32.dll", c"GetTickCount64", old.unwrap()),
            Some(new)
        );
        assert!(now() > 7);
        assert_eq!(replace(c"kernel32.dll", c"NobodyHasThis", new), None);
    }
}
