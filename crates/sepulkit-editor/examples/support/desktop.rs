//! Runs a program on a Windows desktop of its own, where nobody can see its windows and they can't
//! take the focus.
//!
//! The clipboard is the only thing that all desktops share. So the program gives up the right to use
//! it, and whatever it tries, the clipboard stays as it is.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and the handles
// stay open until the program has ended.
#![allow(unsafe_code)]

use std::{env, ffi::OsStr, iter, mem, os::windows::ffi::OsStrExt as _, ptr};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0, WPARAM},
    System::{
        DataExchange::OpenClipboard,
        StationsAndDesktops::{
            CreateDesktopW, GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW,
            OpenWindowStationW, SetProcessWindowStation, UOI_NAME,
        },
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, CreateProcessW, GetCurrentProcess, GetCurrentThreadId,
            GetExitCodeProcess, INFINITE, PROCESS_INFORMATION, STARTUPINFOW, SetPriorityClass,
            WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{
        GetWindowRect, PostMessageW, SendMessageW, USER_DEFAULT_SCREEN_DPI, WA_ACTIVE, WA_INACTIVE,
        WM_ACTIVATE, WM_DPICHANGED,
    },
};

/// In the environment of programs that need a hidden desktop of their own: a number.
pub const NUMBER: &str = "SEPULKIT_HIDDEN_DESKTOP";
/// Everything that windows may do on it.
const ALL_ACCESS: u32 = 0x000f_01ff;
/// Everything that a process may do with what all desktops share, but not `WINSTA_ACCESSCLIPBOARD`.
const NO_CLIPBOARD: u32 = 0x0000_037f & !0x0004;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(iter::once(0)).collect()
}

/// What Windows calls a desktop, or a group of them.
fn name(object: HANDLE) -> String {
    let mut name = [0_u16; 256];
    let mut needed = 0;
    let is_known = unsafe {
        let size = mem::size_of_val(&name) as u32;
        let buffer = name.as_mut_ptr().cast();
        GetUserObjectInformationW(object, UOI_NAME, buffer, size, &mut needed)
    };
    assert!(is_known != 0, "Windows doesn't say what this is called");
    let length = name.iter().position(|unit| *unit == 0).unwrap_or(0);
    String::from_utf16_lossy(&name[..length])
}

/// The desktop where this program belongs. Whatever the environment says, it's never the one of the user.
fn hidden() -> String {
    let number = env::var(NUMBER).ok().and_then(|it| it.parse::<u8>().ok());
    let number = number.map(|number| format!("-{number}"));
    format!("sepulkit-hidden{}", number.unwrap_or_default())
}

/// The desktop that new windows of this thread would be on.
fn current() -> String {
    name(unsafe { GetThreadDesktop(GetCurrentThreadId()) }.cast())
}

/// From now on, Windows refuses whatever this process wants from the clipboard, also emptying it.
fn give_up_clipboard() {
    let station = wide(name(unsafe { GetProcessWindowStation() }.cast()));
    let is_locked = unsafe {
        let station = OpenWindowStationW(station.as_ptr(), 0, NO_CLIPBOARD);
        let is_set = !station.is_null() && SetProcessWindowStation(station) != 0;
        is_set && OpenClipboard(ptr::null_mut()) == 0
    };
    assert!(is_locked, "this could change somebody's clipboard");
}

/// Starts this program again on the hidden desktop and ends with its exit code. Returns only there.
#[allow(dead_code)]
pub fn hide() {
    hide_with_clipboard();
    give_up_clipboard();
}

/// The same for a program that needs the clipboard. Only where that belongs to nobody.
#[allow(dead_code)]
pub fn hide_with_clipboard() {
    if current() == hidden() {
        return;
    }
    let desktop = wide(hidden());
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
    let problem = "this would open a window on the screen";
    assert_eq!(current(), hidden(), "{problem}");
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

/// As if the window came to a screen where everything has another size. 1.5 stands for 150 %. For the
/// user, the window stays as large as it was, unless that's more than the screen has.
///
/// Whoever wants it has to wait until [`gpui_kit::Window::scale_factor`] is the new one.
#[allow(dead_code)]
pub fn set_scale(window: &gpui_kit::Window, scale: f32) {
    let (handle, before) = (handle(window) as usize, window.scale_factor());
    // The window can only answer after whatever it's just doing.
    std::thread::spawn(move || unsafe {
        let handle = handle as HWND;
        let mut place: RECT = mem::zeroed();
        GetWindowRect(handle, &mut place);
        let larger = |length: i32| (length as f32 * scale / before).round() as i32;
        place.right = place.left + larger(place.right - place.left);
        place.bottom = place.top + larger(place.bottom - place.top);
        let dots = (USER_DEFAULT_SCREEN_DPI as f32 * scale).round() as WPARAM;
        let place = ptr::from_ref(&place) as isize;
        SendMessageW(handle, WM_DPICHANGED, (dots << 16) | dots, place);
    });
}

/// As the desktop app does it, so that other programs don't hold up the window.
#[allow(dead_code)]
pub fn raise_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}
