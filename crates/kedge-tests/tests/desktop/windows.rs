//! Windows of other programs on the same desktop.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and Windows only
// calls `look` until `EnumWindows` returns.
#![allow(unsafe_code)]

use std::{
    arch::x86_64::_rdtsc,
    ffi::c_void,
    mem, ptr,
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, FILETIME, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT, WPARAM,
        },
        Graphics::Gdi::ClientToScreen,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, POWERBROADCAST_SETTING,
                PowerSettingRegisterNotification, PowerSettingUnregisterNotification,
            },
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2},
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop,
                UOI_NAME,
            },
            SystemServices::GUID_CONSOLE_DISPLAY_STATE,
            Threading::{
                GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
                TerminateProcess,
            },
            WindowsProgramming::QueryProcessCycleTime,
        },
        UI::{
            Input::KeyboardAndMouse::{MOUSEEVENTF_MOVE, mouse_event},
            WindowsAndMessaging::{
                DEVICE_NOTIFY_CALLBACK, EnumWindows, GA_ROOT, GetAncestor, GetClientRect,
                GetForegroundWindow, GetWindowTextLengthW, GetWindowThreadProcessId,
                IsWindowVisible, PostMessageW, WM_APP, WM_CLOSE, WM_KEYDOWN, WM_KEYUP,
                WindowFromPoint,
            },
        },
    },
    core::BOOL,
};

struct Search {
    process: u32,
    found: HWND,
}

/// The visible window of this process that has a title. Windows sometimes puts one without into it,
/// such as its display of the keyboard's language.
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
    let is_it = process == search.process
        && unsafe { IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) != 0 };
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

/// A message that means nothing, except that something happens.
pub fn nudge(window: isize) {
    unsafe { PostMessageW(window as HWND, WM_APP, 0, 0) };
}

/// What a process has needed so far.
pub struct Used {
    /// How long it had a core.
    ///
    /// Windows' usual times aren't good for this. They grow in steps of 15.6 ms, and whoever runs at
    /// that moment gets the whole step. Something short that a timer starts runs exactly then, so it
    /// looks much more expensive than it is.
    pub time: Duration,
    /// What only this process has in memory, in bytes.
    pub memory: usize,
}

pub fn used(process: u32) -> Used {
    let mut cycles = 0;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX2 {
        cb: mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
        ..Default::default()
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        assert!(!process.is_null(), "there's no such process");
        assert!(QueryProcessCycleTime(process, &raw mut cycles) != 0);
        let size = memory.cb;
        assert!(K32GetProcessMemoryInfo(process, (&raw mut memory).cast(), size) != 0);
        CloseHandle(process);
    }
    Used {
        time: Duration::from_secs_f64(cycles as f64 / cycles_in_a_second()),
        memory: memory.PrivateWorkingSetSize,
    }
}

/// They're always the same, however fast the processor runs at the moment.
fn cycles_in_a_second() -> f64 {
    static CYCLES: OnceLock<f64> = OnceLock::new();
    *CYCLES.get_or_init(|| {
        let now = || unsafe { _rdtsc() };
        let (start, before) = (Instant::now(), now());
        thread::sleep(Duration::from_millis(100));
        (now() - before) as f64 / start.elapsed().as_secs_f64()
    })
}

fn duration(time: FILETIME) -> Duration {
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    Duration::from_nanos(ticks * 100)
}

/// The processes that this one has started and that are still there, with the names of their programs.
pub fn children(process: u32) -> Vec<(String, u32)> {
    let mut entry = PROCESSENTRY32W {
        dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut children = Vec::new();
    unsafe {
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert!(all != INVALID_HANDLE_VALUE);
        let mut is_there = Process32FirstW(all, &mut entry);
        while is_there != 0 {
            if entry.th32ParentProcessID == process {
                let end = entry.szExeFile.iter().position(|unit| *unit == 0);
                let name = &entry.szExeFile[..end.unwrap_or(entry.szExeFile.len())];
                children.push((String::from_utf16_lossy(name), entry.th32ProcessID));
            }
            is_there = Process32NextW(all, &mut entry);
        }
        CloseHandle(all);
    }
    children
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

/// If the display is off, moves the mouse a little and back, which switches it on.
pub fn wake_display() {
    if is_display_on() {
        return;
    }
    unsafe {
        mouse_event(MOUSEEVENTF_MOVE, 1, 0, 0, 0);
        mouse_event(MOUSEEVENTF_MOVE, -1, 0, 0, 0);
    }
    thread::sleep(Duration::from_secs(5));
}

/// Why nobody could see a window at the moment, if that's so.
pub fn screen_problem() -> Option<&'static str> {
    if !is_unlocked() {
        return Some("the computer is locked, or its screen saver is on");
    }
    (!is_display_on()).then_some("the display is off")
}

/// Why nobody could see all of this window at the moment, or it doesn't get what's typed.
pub fn window_problem(window: HWND) -> Option<&'static str> {
    if let Some(problem) = screen_problem() {
        return Some(problem);
    }
    if unsafe { GetForegroundWindow() } != window {
        return Some("another window has the focus");
    }
    let mut area = RECT::default();
    let mut corner = POINT::default();
    unsafe { GetClientRect(window, &mut area) };
    unsafe { ClientToScreen(window, &mut corner) };
    // A few places are enough. Whatever is on top of the window is rarely smaller than this.
    let is_covered = (0..=8)
        .flat_map(|x| (0..=8).map(move |y| (x, y)))
        .any(|(x, y)| {
            let place = POINT {
                x: corner.x + 3 + (area.right - 6) * x / 8,
                y: corner.y + 3 + (area.bottom - 6) * y / 8,
            };
            unsafe { GetAncestor(WindowFromPoint(place), GA_ROOT) != window }
        });
    is_covered.then_some("something covers the window")
}

/// The desktop that gets what the user types has another name while the computer is locked.
fn is_unlocked() -> bool {
    let mut name = [0_u16; 64];
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return false;
        }
        let (buffer, size) = (name.as_mut_ptr().cast(), mem::size_of_val(&name) as u32);
        GetUserObjectInformationW(desktop.cast(), UOI_NAME, buffer, size, ptr::null_mut());
        CloseDesktop(desktop);
    }
    String::from_utf16_lossy(&name).trim_end_matches('\0') == "Default"
}

/// Windows only says it to those who want to hear when it changes, and to them at once.
fn is_display_on() -> bool {
    static STATE: AtomicU32 = AtomicU32::new(u32::MAX);
    unsafe extern "system" fn heard(_: *const c_void, _: u32, setting: *const c_void) -> u32 {
        // It's a number of four bytes: off, on or dimmed.
        let setting = unsafe { &*setting.cast::<POWERBROADCAST_SETTING>() };
        STATE.store(setting.Data[0].into(), Ordering::Release);
        0
    }
    let mut listener = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(heard),
        Context: ptr::null_mut(),
    };
    STATE.store(u32::MAX, Ordering::Release);
    let mut handle = ptr::null_mut();
    let failed = unsafe {
        PowerSettingRegisterNotification(
            &GUID_CONSOLE_DISPLAY_STATE,
            DEVICE_NOTIFY_CALLBACK,
            (&raw mut listener).cast(),
            &mut handle,
        )
    };
    assert_eq!(failed, 0, "Windows doesn't say whether the display is on");
    let start = Instant::now();
    while STATE.load(Ordering::Acquire) == u32::MAX && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(1));
    }
    unsafe { PowerSettingUnregisterNotification(handle as HPOWERNOTIFY) };
    STATE.load(Ordering::Acquire) != 0
}

/// As if the user had clicked on the cross.
pub fn close(window: HWND) {
    unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
}
