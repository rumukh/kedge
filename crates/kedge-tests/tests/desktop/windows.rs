//! Windows of other programs on the same desktop.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and Windows only
// calls `look` until `EnumWindows` returns.
#![allow(unsafe_code)]

use std::ptr;

use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
        },
    },
    core::BOOL,
};

struct Search {
    process: u32,
    found: HWND,
}

/// The first visible window of this process.
pub fn of(process: u32) -> Option<HWND> {
    let mut search = Search {
        process,
        found: ptr::null_mut(),
    };
    unsafe { EnumWindows(Some(look), &raw mut search as LPARAM) };
    (!search.found.is_null()).then_some(search.found)
}

unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
    let search = unsafe { &mut *(search as *mut Search) };
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    let is_it = process == search.process && unsafe { IsWindowVisible(window) } != 0;
    if is_it {
        search.found = window;
    }
    BOOL::from(!is_it)
}

/// As if the user had clicked on the cross.
pub fn close(window: HWND) {
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
}
