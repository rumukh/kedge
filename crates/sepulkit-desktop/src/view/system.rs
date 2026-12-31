//! What GPUI has no way for on Windows.

// Every call gets valid pointers to local values, or none at all.
#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    iter,
    os::windows::ffi::OsStrExt as _,
    path::Path,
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
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device,
            },
            DirectManipulation::{DirectManipulationManager, IDirectManipulationManager},
        },
        Storage::EnhancedStorage::{
            PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand,
            PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage,
            StructuredStorage::PROPVARIANT,
        },
        UI::{
            Accessibility::{
                AutomationIdentifierType_Property, ControlType_Property_GUID, UiaLookupId,
            },
            Shell::{
                IVirtualDesktopManager,
                PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow},
                VirtualDesktopManager,
            },
        },
    },
    core::GUID,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME, HWND, INVALID_HANDLE_VALUE, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute},
        Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
    },
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        Registry::{HKEY_CLASSES_ROOT, RRF_RT_ANY, RegGetValueW},
        StationsAndDesktops::{GetThreadDesktop, GetUserObjectInformationW, UOI_NAME},
        SystemInformation::{GetSystemTimePreciseAsFileTime, GetTickCount},
        Threading::{
            ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentProcessId, GetCurrentThread,
            GetCurrentThreadId, GetProcessTimes, INFINITE, OpenThread, SetPriorityClass,
            SetThreadPriority, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
            THREAD_SET_LIMITED_INFORMATION,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{
            GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
            LASTINPUTINFO, SendInput, SetFocus, VK_MENU,
        },
        WindowsAndMessaging::{
            AllowSetForegroundWindow, GWL_STYLE, GetCaretBlinkTime, GetForegroundWindow,
            GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, IsIconic, MB_ICONERROR,
            MessageBoxW, SPI_GETCARETTIMEOUT, SW_HIDE, SW_RESTORE, SW_SHOWMAXIMIZED,
            SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPlacement,
            SetWindowPos, ShowWindow, SystemParametersInfoW, WINDOWPLACEMENT, WS_MAXIMIZE,
        },
    },
};

use crate::program::tell_launcher;

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(iter::once(0)).collect()
}

/// Whether the windows of this program are on a desktop that no user sees. An agent that works on
/// Sepulkit starts it there, for example.
pub fn is_hidden() -> bool {
    let mut name = [0_u16; 256];
    let size = size_of_val(&name) as u32;
    let is_known = unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId());
        let buffer = name.as_mut_ptr().cast();
        GetUserObjectInformationW(desktop.cast(), UOI_NAME, buffer, size, ptr::null_mut())
    };
    let name = String::from_utf16_lossy(&name);
    is_known != 0 && name.trim_end_matches('\0') != "Default"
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

/// Tells the user why there's no window. Waits until the user has seen it. If another program has
/// started this one to watch it, that's the one that does this. `kind` tells it what to make of it,
/// see `sepulkit_supervisor::launch`.
pub fn show_problem(kind: &str, problem: &str, is_test: bool) {
    if tell_launcher(&format!("{kind}{problem}")) || is_test {
        return;
    }
    let (text, title) = (wide(problem), wide("Sepulkit"));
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

/// Lets this process be gone soon after its end, also while others use all processors.
///
/// Windows has to run each of its threads once more for that, and those with the lowest priority
/// don't get a turn for seconds. NVIDIA's driver has more than twenty of them.
pub fn end_soon() {
    let mut thread = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    unsafe {
        let process = GetCurrentProcessId();
        // Windows only has a list of the threads of all processes.
        let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if all == INVALID_HANDLE_VALUE {
            return;
        }
        let mut is_there = Thread32First(all, &mut thread);
        while is_there != 0 {
            if thread.th32OwnerProcessID == process {
                let own = OpenThread(THREAD_SET_LIMITED_INFORMATION, 0, thread.th32ThreadID);
                if !own.is_null() {
                    SetThreadPriority(own, THREAD_PRIORITY_NORMAL);
                    CloseHandle(own);
                }
            }
            is_there = Thread32Next(all, &mut thread);
        }
        CloseHandle(all);
    }
}

/// What Windows calls this window. Other programs can use this number, too.
///
/// Whatever does something with it below may only be called while GPUI does nothing, because
/// Windows calls it back at once.
pub fn number(window: &Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

/// Says which program starts this window again. Windows remembers that for years if the user pins
/// the window to the taskbar, but the program of this version will be gone after some others.
pub fn set_program(window: isize, app: &str, program: &Path) -> windows::core::Result<()> {
    let program = program.display();
    let window = windows::Win32::Foundation::HWND(window as _);
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(window)?;
        // The ID comes last, because Windows looks at the others when it changes.
        for (key, value) in [
            (PKEY_AppUserModel_RelaunchCommand, format!("\"{program}\"")),
            (
                PKEY_AppUserModel_RelaunchDisplayNameResource,
                "Sepulkit".into(),
            ),
            (
                PKEY_AppUserModel_RelaunchIconResource,
                format!("{program},0"),
            ),
            (PKEY_AppUserModel_ID, app.to_owned()),
        ] {
            store.SetValue(&key, &PROPVARIANT::from(&*value))?;
        }
        store.Commit()
    }
}

pub fn is_minimized(window: isize) -> bool {
    unsafe { IsIconic(window as HWND) != 0 }
}

/// Whether what the user types goes to this window.
pub fn is_in_front(window: isize) -> bool {
    let front = unsafe { GetForegroundWindow() };
    front as isize == window
}

/// How long the user has neither pressed a key nor moved the mouse, in no program. `None` if nobody
/// knows.
pub fn quiet_for() -> Option<Duration> {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let is_known = unsafe { GetLastInputInfo(&mut last) } != 0;
    let time = unsafe { GetTickCount() }.wrapping_sub(last.dwTime);
    is_known.then(|| Duration::from_millis(time.into()))
}

/// Lets a window of another process take the place in front, if it's ours.
pub fn let_come_to_front(process: u32) {
    unsafe { AllowSetForegroundWindow(process) };
}

/// Brings a window to the front. GPUI's own way would put one that was started without showing it
/// back to its first place.
pub fn activate(window: isize) {
    let window = window as HWND;
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetFocus(window);
        if SetForegroundWindow(window) == 0 || GetForegroundWindow() != window {
            // Windows only lets a program do this that has just got a key.
            let alt = |flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_MENU,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            };
            let keys = [alt(0), alt(KEYEVENTF_KEYUP)];
            SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32);
            SetForegroundWindow(window);
        }
    }
}

/// Whether this window comes and goes as other windows do, or from one moment to the next.
pub fn set_animated(window: isize, is_animated: bool) {
    set_attribute(window, DWMWA_TRANSITIONS_FORCEDISABLED, !is_animated);
}

/// Keeps a window from the screen, although it's there for everything else.
pub fn set_cloaked(window: isize, is_cloaked: bool) {
    set_attribute(window, DWMWA_CLOAK, is_cloaked);
}

fn set_attribute(window: isize, attribute: i32, is_on: bool) {
    let (is_on, size) = (i32::from(is_on), size_of::<i32>() as u32);
    let value = (&raw const is_on).cast();
    unsafe { DwmSetWindowAttribute(window as HWND, attribute as u32, value, size) };
}

fn virtual_desktops() -> windows::core::Result<IVirtualDesktopManager> {
    unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER) }
}

/// The virtual desktop of a window, if the user is looking at another one. Blocks, because another
/// program has to answer.
pub fn other_desktop(window: isize) -> Option<GUID> {
    let window = windows::Win32::Foundation::HWND(window as _);
    let desktops = virtual_desktops().ok()?;
    let is_here = unsafe { desktops.IsWindowOnCurrentVirtualDesktop(window) };
    match is_here.ok()?.as_bool() {
        true => None,
        false => unsafe { desktops.GetWindowDesktopId(window) }.ok(),
    }
}

/// Puts a window of this program there. Blocks.
pub fn move_to_desktop(window: isize, desktop: &GUID) -> windows::core::Result<()> {
    let window = windows::Win32::Foundation::HWND(window as _);
    unsafe { virtual_desktops()?.MoveWindowToDesktop(window, desktop) }
}

fn placement(window: HWND) -> WINDOWPLACEMENT {
    let mut place = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(window, &mut place) };
    place
}

/// Where a window is when it's neither maximized nor minimized: its left, top, right and bottom
/// edge.
pub fn usual_area(window: isize) -> [i32; 4] {
    let area = placement(window as HWND).rcNormalPosition;
    [area.left, area.top, area.right, area.bottom]
}

/// The same for a window that nobody sees yet.
pub fn set_usual_area(window: isize, [left, top, right, bottom]: [i32; 4]) {
    let mut place = placement(window as HWND);
    place.showCmd = SW_HIDE as u32;
    place.rcNormalPosition = RECT {
        left,
        top,
        right,
        bottom,
    };
    unsafe { SetWindowPlacement(window as HWND, &place) };
}

/// Shows a window for the first time, right behind another one, so nobody sees it yet.
pub fn show_behind(window: isize, other: isize) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
    unsafe { SetWindowPos(window as HWND, other as HWND, 0, 0, 0, 0, flags) };
}

/// The same, and exactly where the other one is. Returns whether that's so, or the other one is
/// minimized, and then this one is, too.
pub fn show_like(window: isize, other: isize) -> bool {
    let (window, other) = (window as HWND, other as HWND);
    let mut place = placement(other);
    let mut area = RECT::default();
    unsafe {
        GetWindowRect(other, &mut area);
        let state = place.showCmd as i32;
        place.showCmd = match state == SW_SHOWMINIMIZED {
            true => SW_SHOWMINNOACTIVE,
            false => SW_HIDE,
        } as u32;
        // The first time, it may come to a screen with another resolution, and changes its size.
        for _ in 0..2 {
            SetWindowPlacement(window, &place);
        }
        if state == SW_SHOWMINIMIZED {
            return false;
        }
        if state == SW_SHOWMAXIMIZED {
            // Windows only has a way to do this that also brings it to the front.
            let style = GetWindowLongPtrW(window, GWL_STYLE);
            SetWindowLongPtrW(window, GWL_STYLE, style | WS_MAXIMIZE as isize);
        }
        SetWindowPos(
            window,
            other,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
    }
    true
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
        let shared = Arc::new(Shared {
            window: number(window)?,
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
    use windows_sys::Win32::System::Threading::{GetThreadPriority, THREAD_PRIORITY_IDLE};

    use super::*;

    #[test]
    fn it_knows_what_windows_can_open() {
        assert!(is_registered("https") || is_registered("http"));
        assert!(!is_registered("sepulkit-nobody-has-this"));
    }

    #[test]
    fn at_the_end_every_thread_gets_its_turn() {
        let (to, first) = std::sync::mpsc::channel();
        let (go_on, waiting) = std::sync::mpsc::channel::<()>();
        let idle = thread::spawn(move || {
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE) };
            let priority = || unsafe { GetThreadPriority(GetCurrentThread()) };
            to.send(priority()).unwrap();
            waiting.recv().unwrap();
            priority()
        });
        assert_eq!(first.recv().unwrap(), THREAD_PRIORITY_IDLE);
        end_soon();
        go_on.send(()).unwrap();
        assert_eq!(idle.join().unwrap(), THREAD_PRIORITY_NORMAL);
    }

    #[test]
    fn a_cursor_blinks_slowly() {
        let (blink, timeout) = caret();
        assert!(blink.is_none_or(|time| time >= Duration::from_millis(100)));
        assert!(timeout.is_none_or(|time| time >= Duration::from_millis(100)));
    }
}
