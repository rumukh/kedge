//! All unsafe code of this crate that Windows needs.

#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString, c_void},
    fs, io,
    mem::{forget, zeroed},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::{Child, Command},
    ptr::{null, null_mut},
    sync::Arc,
};

use tokio::sync::Notify;
use uuid::Uuid;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_SUCCESS, FILETIME, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_TIMEOUT,
        },
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            Console::SetConsoleCtrlHandler,
            Diagnostics::{
                Debug::{
                    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX,
                    SetErrorMode,
                },
                ToolHelp::{
                    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                    TH32CS_SNAPPROCESS,
                },
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Registry::{
                HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW,
                RegOpenKeyExW, RegSetValueExW,
            },
            Threading::{
                GetProcessTimes, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW,
                RegisterWaitForSingleObject, TerminateProcess, UnregisterWaitEx,
                WT_EXECUTEINWAITTHREAD, WT_EXECUTEONLYONCE, WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
        },
    },
    core::BOOL,
};

use super::Program;
use crate::state::Process;

pub fn identify(number: u32) -> io::Result<Process> {
    let handle = open(number)?;
    let started = started(&handle)?;
    Ok(Process { number, started })
}

pub fn lives(process: &Process) -> bool {
    find(process).is_some()
}

pub fn kill(process: &Process) {
    if let Some(handle) = find(process) {
        // SAFETY: The handle is valid. If this fails, the process is ending already.
        unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
    }
}

/// Hears when a process ends. Whoever doesn't need that any more can drop it.
pub struct End {
    /// Windows has a pointer to it, as long as it waits.
    has_ended: Arc<Notify>,
    wait: HANDLE,
    /// It has to stay open for that.
    _process: OwnedHandle,
}

// SAFETY: Any thread may end the wait, and that's all that's done with its handle.
unsafe impl Send for End {}
// SAFETY: See above.
unsafe impl Sync for End {}

impl End {
    /// Fails if it has ended already.
    pub fn of(process: &Process) -> io::Result<Self> {
        unsafe extern "system" fn tell(has_ended: *mut c_void, _: u8) {
            // SAFETY: It's the one from below, and `drop` only lets go of it when this is over.
            unsafe { &*has_ended.cast::<Notify>() }.notify_one();
        }
        let process = find(process).ok_or(io::ErrorKind::NotFound)?;
        let has_ended = Arc::<Notify>::default();
        let mut wait = null_mut();
        // SAFETY: A place to write to, a valid handle, and a function with the right signature. The
        // handle and what the function gets are there until `drop` has ended the wait.
        check(unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                process.as_raw_handle(),
                Some(tell),
                Arc::as_ptr(&has_ended).cast(),
                INFINITE,
                WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE,
            )
        })?;
        Ok(Self {
            has_ended,
            wait,
            _process: process,
        })
    }

    pub async fn wait(&self) {
        self.has_ended.notified().await;
    }
}

impl Drop for End {
    fn drop(&mut self) {
        // SAFETY: Nobody else ends this wait. With the second argument, this only returns when nobody
        // is in `tell` any more.
        let is_over = unsafe { UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE) } != 0;
        if !is_over {
            // Windows may still use it, so it stays forever.
            forget(self.has_ended.clone());
        }
    }
}

pub fn programs_in(folder: &Path) -> io::Result<Vec<Program>> {
    // Upper and lower case are the same.
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    let folder = PathBuf::from(lower(folder));
    // SAFETY: No pointers are involved. A failure returns an invalid handle.
    let all = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if all == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
    let all = unsafe { OwnedHandle::from_raw_handle(all) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    let mut programs = Vec::new();
    // SAFETY: A valid handle, and an entry that knows its own size. The same goes for the next ones.
    let mut has_more = unsafe { Process32FirstW(all.as_raw_handle(), &mut entry) } != 0;
    while has_more {
        // Those of other users can't be opened.
        if let Ok(handle) = open(entry.th32ProcessID)
            && let (Ok(path), Ok(started)) = (path_of(&handle), started(&handle))
            && Path::new(&lower(&path)).starts_with(&folder)
        {
            programs.push(Program {
                process: Process {
                    number: entry.th32ProcessID,
                    started,
                },
                parent: entry.th32ParentProcessID,
                path,
            });
        }
        // SAFETY: See above.
        has_more = unsafe { Process32NextW(all.as_raw_handle(), &mut entry) } != 0;
    }
    Ok(programs)
}

fn path_of(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut path = vec![0_u16; 32 * 1024];
    let mut length = path.len() as u32;
    // SAFETY: A valid handle, and a place to write to with its length.
    check(unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut length)
    })?;
    Ok(OsString::from_wide(&path[..length as usize]).into())
}

/// The windows of a process that the user can see.
fn windows_of(process: &Process) -> Vec<HWND> {
    struct Search {
        process: u32,
        found: Vec<HWND>,
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: `EnumWindows` hands on what it was given below, and only until it returns.
        let search = unsafe { &mut *(search as *mut Search) };
        let mut process = 0;
        // SAFETY: The place to write to is valid. If the window is gone, both say nothing.
        unsafe {
            GetWindowThreadProcessId(window, &mut process);
            if process == search.process && IsWindowVisible(window) != 0 {
                search.found.push(window);
            }
        }
        1
    }
    let mut search = Search {
        process: process.number,
        found: Vec::new(),
    };
    // SAFETY: The function has the right signature, and the search lives until this returns.
    unsafe { EnumWindows(Some(look), (&raw mut search) as LPARAM) };
    search.found
}

pub fn ask_to_end(process: &Process) {
    for window in windows_of(process) {
        // SAFETY: No pointers are involved. If the window is gone, nothing happens.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

pub fn has_window(process: &Process) -> bool {
    lives(process) && !windows_of(process).is_empty()
}

fn find(process: &Process) -> Option<OwnedHandle> {
    let handle = open(process.number).ok()?;
    // SAFETY: The handle is valid. Without a time to wait, this returns at once.
    let is_running = unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } == WAIT_TIMEOUT;
    let is_it = is_running && started(&handle).ok()? == process.started;
    is_it.then_some(handle)
}

fn open(number: u32) -> io::Result<OwnedHandle> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
    // SAFETY: No pointers are involved. A failure returns null.
    let handle = unsafe { OpenProcess(access, 0, number) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// In steps of 100 ns since 1601.
fn started(process: &OwnedHandle) -> io::Result<u64> {
    // SAFETY: Plain C structs of numbers.
    let mut times: [FILETIME; 4] = unsafe { zeroed() };
    let [started, ended, kernel, user] = &mut times;
    // SAFETY: A valid handle, and four different places to write to.
    check(unsafe { GetProcessTimes(process.as_raw_handle(), started, ended, kernel, user) })?;
    Ok(u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime))
}

/// Programs that are started afterwards still get it. That's different from the setting without a
/// function, which they would inherit.
pub fn ignore_ctrl_c() {
    unsafe extern "system" fn nothing(_: u32) -> i32 {
        1
    }
    // SAFETY: The function has the right signature, and it exists for as long as the process.
    unsafe { SetConsoleCtrlHandler(Some(nothing), 1) };
}

/// From now on, the child ends with this process, however that ends. What the child has started
/// doesn't: that can be Sepulkit's host. It counts for as long as the result lives.
pub fn tie(child: &Child) -> io::Result<OwnedHandle> {
    // SAFETY: Both arguments may be null. A failure returns null.
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The call succeeded, so this is a valid handle that nobody else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    let size = size_of_val(&limits) as u32;
    let kind = JobObjectExtendedLimitInformation;
    // SAFETY: The handle is valid, and the limits are of the right kind and size.
    check(unsafe {
        SetInformationJobObject(job.as_raw_handle(), kind, (&raw const limits).cast(), size)
    })?;
    // SAFETY: Both handles are valid.
    check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) })?;
    Ok(job)
}

pub fn no_error_dialogs() {
    let mode = SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX;
    // SAFETY: Only sets a flag of this process.
    unsafe { SetErrorMode(mode) };
}

pub fn set_listed_version(sepulkit: &Path, number: &str) -> io::Result<()> {
    // Inno Setup names it after the ID in `installer/sepulkit.iss`.
    const ENTRY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Sepulkit_is1";
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let done = |error: u32| match error {
        ERROR_SUCCESS => Ok(()),
        error => Err(io::Error::from_raw_os_error(error as i32)),
    };
    let (entry, name, number) = (wide(ENTRY), wide("DisplayVersion"), wide(number));

    // There can be another Sepulkit on this computer, and the entry only belongs to one.
    let icon_name = wide("DisplayIcon");
    let mut icon = vec![0_u16; 32 * 1024];
    let mut size = size_of_val(&icon[..]) as u32;
    // SAFETY: Both names end in a zero, and the place to write to is as large as it says. Whatever
    // is written there ends in a zero, too.
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            entry.as_ptr(),
            icon_name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            icon.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let length = icon.iter().position(|unit| *unit == 0).unwrap_or(0);
    let icon = fs::canonicalize(OsString::from_wide(&icon[..length]));
    let is_ours = icon.is_ok_and(|icon| {
        let sepulkit = fs::canonicalize(sepulkit);
        sepulkit.is_ok_and(|sepulkit| icon.starts_with(sepulkit))
    });
    if found != ERROR_SUCCESS || !is_ours {
        return Ok(());
    }

    let mut key = null_mut();
    // SAFETY: The name ends in a zero, and the place to write to is valid.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            entry.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    done(opened)?;
    // SAFETY: The key is open. Both texts end in a zero, and the size is that of the number.
    let set = unsafe {
        let size = size_of_val(&number[..]) as u32;
        let set = RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, number.as_ptr().cast(), size);
        RegCloseKey(key);
        set
    };
    done(set)
}

pub fn free_space(folder: &Path) -> io::Result<u64> {
    let folder: Vec<u16> = OsStr::new(folder).encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: The path ends in a zero, the place to write to is valid, and the others may be null.
    check(unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, null_mut(), null_mut()) })?;
    Ok(free)
}

fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Not needed here: the commands of a host end with it, because Windows closes their jobs.
#[derive(Clone, Default)]
pub struct Groups;

impl Groups {
    pub fn prepare(_is_service: bool) -> Self {
        Self
    }

    pub fn command(&self, program: &Path, _instance: Uuid) -> Command {
        Command::new(program)
    }

    pub fn try_out(&self, _prepare: impl Fn(&mut Command)) -> Result<(), String> {
        Ok(())
    }

    pub fn variables(&self) -> &[(&'static str, OsString)] {
        &[]
    }

    pub fn tidy_up(&self, _instance: Uuid, _was_in_order: bool) {}

    pub fn end_all(&self) {}
}
