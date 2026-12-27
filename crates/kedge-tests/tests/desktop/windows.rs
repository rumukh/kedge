//! Windows of other programs on the same desktop.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and Windows only
// calls `look` until `EnumWindows` returns.
#![allow(unsafe_code)]

use std::{mem, ptr, time::Duration};

use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HWND, LPARAM, WPARAM},
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2},
            Threading::{
                GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_TERMINATE, TerminateProcess,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
            WM_KEYDOWN, WM_KEYUP,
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

/// As if the user had pressed this key and let it go. Only for letters and digits.
pub fn press(window: isize, key: u8) {
    let window = window as HWND;
    unsafe {
        PostMessageW(window, WM_KEYDOWN, WPARAM::from(key), 1);
        PostMessageW(
            window,
            WM_KEYUP,
            WPARAM::from(key),
            0xc000_0001_u32 as LPARAM,
        );
    }
}

/// What a process has needed so far.
pub struct Used {
    pub time: Duration,
    /// What only this process has in memory, in bytes.
    pub memory: usize,
}

pub fn used(process: u32) -> Used {
    let mut times = [FILETIME::default(); 4];
    let mut memory = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        assert!(!process.is_null(), "there's no such process");
        let [created, ended, kernel, user] = &mut times;
        assert!(GetProcessTimes(process, created, ended, kernel, user) != 0);
        let size = memory.cb;
        assert!(K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), size) != 0);
        CloseHandle(process);
    }
    Used {
        time: duration(times[2]) + duration(times[3]),
        memory: memory.PrivateWorkingSetSize,
    }
}

fn duration(time: FILETIME) -> Duration {
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks * 100)
}

/// What all cores together have done since the computer was started.
pub struct Cores {
    pub idle: Duration,
    pub all: Duration,
}

pub fn cores() -> Cores {
    let mut times = [FILETIME::default(); 3];
    let [idle, kernel, user] = &mut times;
    let is_known = unsafe { GetSystemTimes(idle, kernel, user) };
    assert!(is_known != 0);
    let [idle, kernel, user] = times.map(duration);
    // Being idle is a part of what the kernel does.
    let all = kernel + user;
    Cores { idle, all }
}

/// Ends a process without a warning, like a crash.
pub fn kill(process: u32) {
    unsafe {
        let process = OpenProcess(PROCESS_TERMINATE, 0, process);
        assert!(!process.is_null(), "there's no such process");
        assert!(TerminateProcess(process, 1) != 0);
        CloseHandle(process);
    }
}

/// As if the user had clicked on the cross.
pub fn close(window: HWND) {
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
}
