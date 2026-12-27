//! Runs a program on a Windows desktop of its own, where nobody can see its windows and they can't
//! take the focus.
//!
//! The clipboard is the only thing that all desktops share, so a program there must not use it.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and the handles
// stay open until the program has ended.
#![allow(unsafe_code)]

use std::{env, ffi::OsStr, iter, mem, os::windows::ffi::OsStrExt as _, ptr};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, WAIT_OBJECT_0, WPARAM},
    System::{
        StationsAndDesktops::{
            CreateDesktopW, GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
        },
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, CreateProcessW, GetCurrentProcess, GetCurrentThreadId,
            GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, STARTUPINFOW, SetPriorityClass,
            WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{PostMessageW, WA_ACTIVE, WA_INACTIVE, WM_ACTIVATE},
};

const NAME: &str = "kedge-hidden";
/// Everything that windows may do on it.
const ALL_ACCESS: u32 = 0x000f_01ff;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(iter::once(0)).collect()
}

/// The desktop that new windows of this thread would be on.
fn current() -> String {
    let mut name = [0_u16; 256];
    let mut needed = 0;
    let is_known = unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId());
        let size = mem::size_of_val(&name) as u32;
        let buffer = name.as_mut_ptr().cast();
        GetUserObjectInformationW(desktop.cast(), UOI_NAME, buffer, size, &mut needed)
    };
    assert!(is_known != 0, "Windows doesn't say which desktop this is");
    let length = name.iter().position(|unit| *unit == 0).unwrap_or(0);
    String::from_utf16_lossy(&name[..length])
}

/// Starts this program again on the hidden desktop and ends with its exit code. Returns only there.
pub fn hide() {
    if current() == NAME {
        return;
    }
    let desktop = wide(NAME);
    let program = env::current_exe().expect("the program has a path");
    let arguments = env::args()
        .skip(1)
        .map(|argument| format!(" \"{argument}\""));
    let command = format!("\"{}\"{}", program.display(), arguments.collect::<String>());
    let mut command = wide(command);
    let mut code = 1;
    unsafe {
        let handle = CreateDesktopW(
            desktop.as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            ALL_ACCESS,
            ptr::null(),
        );
        assert!(!handle.is_null(), "Windows gives us no desktop");
        let startup = STARTUPINFOW {
            cb: mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_ptr().cast_mut(),
            ..mem::zeroed()
        };
        let mut process: PROCESS_INFORMATION = mem::zeroed();
        let has_started = CreateProcessW(
            ptr::null(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            0,
            ptr::null(),
            ptr::null(),
            &startup,
            &mut process,
        );
        assert!(has_started != 0, "the program can't be started there");
        let has_ended = WaitForSingleObject(process.hProcess, INFINITE) == WAIT_OBJECT_0;
        if has_ended {
            GetExitCodeProcess(process.hProcess, &mut code);
        }
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    std::process::exit(code as i32);
}

/// Call this right before opening a window.
pub fn assert_hidden() {
    assert_eq!(current(), NAME, "this would open a window on the screen");
}

/// What Windows calls a window.
#[allow(dead_code)]
pub fn handle(window: &gpui_kit::Window) -> HWND {
    let handle = HasWindowHandle::window_handle(window).expect("the window is there");
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        unreachable!("this is Windows");
    };
    handle.hwnd.get() as HWND
}

/// Tells a window that it's the active one. On the hidden desktop, nobody else does.
#[allow(dead_code)]
pub fn activate(window: &gpui_kit::Window) {
    unsafe { PostMessageW(handle(window), WM_ACTIVATE, WA_ACTIVE as WPARAM, 0) };
}

/// Tells a window that the user has gone to another one.
#[allow(dead_code)]
pub fn deactivate(window: &gpui_kit::Window) {
    unsafe { PostMessageW(handle(window), WM_ACTIVATE, WA_INACTIVE as WPARAM, 0) };
}

/// As the desktop app does it, so that other programs don't hold up the window.
#[allow(dead_code)]
pub fn raise_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}
