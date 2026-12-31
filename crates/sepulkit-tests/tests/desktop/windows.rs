//! Windows of other programs on the same desktop.

// Rust has no safe way to do this. Every call gets valid pointers to local values, and Windows only
// calls `look` until `EnumWindows` returns.
#![allow(unsafe_code)]

use std::{
    arch::x86_64::_rdtsc,
    ffi::c_void,
    mem,
    path::{Path, PathBuf},
    ptr,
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
            CloseHandle, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, POINT, RECT, WPARAM,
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
            ProcessStatus::{
                K32EnumProcesses, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX2,
            },
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop,
                UOI_NAME,
            },
            SystemServices::GUID_CONSOLE_DISPLAY_STATE,
            Threading::{
                GetCurrentThreadId, GetProcessTimes, GetSystemTimes, OpenProcess,
                PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
                WaitForSingleObject,
            },
            WindowsProgramming::QueryProcessCycleTime,
        },
        UI::{
            Input::KeyboardAndMouse::{MOUSEEVENTF_MOVE, mouse_event},
            WindowsAndMessaging::{
                DEVICE_NOTIFY_CALLBACK, EnumWindows, GA_ROOT, GUI_POPUPMENUMODE, GUITHREADINFO,
                GetAncestor, GetClientRect, GetForegroundWindow, GetGUIThreadInfo,
                GetWindowPlacement, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
                GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SHOW_WINDOW_CMD,
                SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
                ShowWindow, WINDOWPLACEMENT, WM_APP, WM_CANCELMODE, WM_CHAR, WM_CLOSE, WM_KEYDOWN,
                WM_KEYUP, WindowFromPoint,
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

/// A window of an app that's in a certain folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shown {
    pub window: isize,
    pub process: u32,
}

/// All visible windows of programs in this folder, from the front to the back. Other tests may have
/// some on the same desktop.
pub fn of_programs_in(folder: &Path) -> Vec<Shown> {
    unsafe extern "system" fn collect(window: HWND, all: LPARAM) -> BOOL {
        let all = unsafe { &mut *(all as *mut Vec<Shown>) };
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(window, &mut process) };
        if unsafe { IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) != 0 } {
            let window = window as isize;
            all.push(Shown { window, process });
        }
        1
    }
    let mut all = Vec::new();
    unsafe { EnumWindows(Some(collect), &raw mut all as LPARAM) };
    all.retain(|it: &Shown| program_of(it.process).is_some_and(|it| it.starts_with(folder)));
    all
}

/// A process: its number, and when it was started. The number alone can belong to another one a moment later.
pub type Process = (u32, u64);

/// The processes that run this program.
pub fn processes_of(program: &Path) -> Vec<Process> {
    let mut all = vec![0_u32; 16 * 1024];
    let mut size = 0;
    let room = mem::size_of_val(&all[..]) as u32;
    let is_known = unsafe { K32EnumProcesses(all.as_mut_ptr(), room, &mut size) };
    assert!(is_known != 0 && size < room);
    all.truncate(size as usize / mem::size_of::<u32>());
    let runs_it = |process: u32| {
        with_process(process, |process| {
            let runs_it = program_of_open(process).as_deref() == Some(program);
            start_of(process).filter(|_| runs_it)
        })
    };
    all.into_iter()
        .filter_map(|process| Some((process, runs_it(process)?)))
        .collect()
}

fn with_process<T>(process: u32, look: impl FnOnce(HANDLE) -> Option<T>) -> Option<T> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if process.is_null() {
            return None;
        }
        let seen = look(process);
        CloseHandle(process);
        seen
    }
}

fn start_of(process: HANDLE) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [start, end, kernel, user] = &mut times;
    let is_known = unsafe { GetProcessTimes(process, start, end, kernel, user) } != 0;
    is_known.then(|| u64::from(start.dwHighDateTime) << 32 | u64::from(start.dwLowDateTime))
}

/// What the taskbar starts if the user pins this window.
pub fn starts_with(window: isize) -> String {
    use windows::Win32::{
        Foundation::HWND,
        Storage::EnhancedStorage::PKEY_AppUserModel_RelaunchCommand,
        System::Com::CoIncrementMTAUsage,
        UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
    };
    let window = HWND(window as _);
    let command = unsafe {
        CoIncrementMTAUsage().unwrap();
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window).unwrap();
        store.GetValue(&PKEY_AppUserModel_RelaunchCommand)
    };
    command.unwrap().to_string()
}

fn program_of(process: u32) -> Option<PathBuf> {
    with_process(process, program_of_open)
}

fn program_of_open(process: HANDLE) -> Option<PathBuf> {
    let mut name = [0_u16; 1024];
    let mut length = name.len() as u32;
    let is_known = unsafe {
        let name = name.as_mut_ptr();
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, name, &mut length) != 0
    };
    is_known.then(|| String::from_utf16_lossy(&name[..length as usize]).into())
}

/// What's written at the top of a window.
pub fn title(window: isize) -> String {
    let mut title = [0_u16; 500];
    let length = unsafe { GetWindowTextW(window as HWND, title.as_mut_ptr(), title.len() as i32) };
    String::from_utf16_lossy(&title[..length as usize])
}

/// Where a window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// From the left, from the top, the width, and the height.
    pub now: [i32; 4],
    /// The same when it's neither maximized nor minimized.
    pub usual: [i32; 4],
    pub is_maximized: bool,
    pub is_minimized: bool,
}

pub fn place(window: isize) -> Place {
    let window = window as HWND;
    let mut now = RECT::default();
    let mut place = WINDOWPLACEMENT {
        length: mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe {
        assert!(GetWindowRect(window, &mut now) != 0, "the window is gone");
        assert!(GetWindowPlacement(window, &mut place) != 0);
    }
    let area = |it: RECT| [it.left, it.top, it.right - it.left, it.bottom - it.top];
    Place {
        now: area(now),
        usual: area(place.rcNormalPosition),
        is_maximized: place.showCmd == SW_SHOWMAXIMIZED as u32,
        is_minimized: place.showCmd == SW_SHOWMINIMIZED as u32,
    }
}

pub fn move_to(window: isize, [left, top, width, height]: [i32; 4]) {
    let flags = SWP_NOACTIVATE | SWP_NOZORDER;
    let window = window as HWND;
    unsafe { SetWindowPos(window, ptr::null_mut(), left, top, width, height, flags) };
}

pub fn show(window: isize, how: SHOW_WINDOW_CMD) {
    unsafe { ShowWindow(window as HWND, how) };
}

/// As if the user had pressed this key and let it go. Only for letters, digits and keys like F11.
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

/// The user writes this.
pub fn write(window: isize, text: &str) {
    for unit in text.encode_utf16() {
        unsafe { PostMessageW(window as HWND, WM_CHAR, WPARAM::from(unit), 1) };
    }
}

/// A message that means nothing, except that something happens.
pub fn nudge(window: isize) {
    unsafe { PostMessageW(window as HWND, WM_APP, 0, 0) };
}

/// A right click on some fields opens a menu of Windows itself. Its window does nothing else until
/// somebody chooses something, and on a desktop that nobody sees, that would be never. So another
/// thread closes it after a moment. Call this on the thread of the window.
pub fn close_menus() {
    let thread = unsafe { GetCurrentThreadId() };
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(200));
            let mut info = GUITHREADINFO {
                cbSize: mem::size_of::<GUITHREADINFO>() as u32,
                ..unsafe { mem::zeroed() }
            };
            let is_known = unsafe { GetGUIThreadInfo(thread, &raw mut info) } != 0;
            if is_known && info.flags & GUI_POPUPMENUMODE != 0 {
                unsafe { PostMessageW(info.hwndMenuOwner, WM_CANCELMODE, 0, 0) };
            }
        }
    });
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

/// Ends a process without a warning, like a crash. It may be gone by now, and somebody else can have its number.
/// After this, it has no window any more.
pub fn try_to_kill((process, start): Process) -> bool {
    unsafe {
        let looking = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        let process = OpenProcess(looking | PROCESS_TERMINATE, 0, process);
        if process.is_null() {
            return false;
        }
        let is_it = start_of(process) == Some(start);
        let is_killed = is_it && TerminateProcess(process, 1) != 0;
        if is_it {
            WaitForSingleObject(process, 60_000);
        }
        CloseHandle(process);
        is_killed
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
