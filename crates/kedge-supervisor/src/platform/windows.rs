//! All unsafe code of this crate that Windows needs.

#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    io,
    mem::zeroed,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    process::{Child, Command},
    ptr::{null, null_mut},
};

use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{FILETIME, WAIT_TIMEOUT},
    Storage::FileSystem::GetDiskFreeSpaceExW,
    System::{
        Console::SetConsoleCtrlHandler,
        Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
        },
    },
};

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
/// doesn't: that can be Kedge's host. It counts for as long as the result lives.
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

    pub fn variables(&self) -> &[(&'static str, OsString)] {
        &[]
    }

    pub fn tidy_up(&self, _instance: Uuid, _was_in_order: bool) {}

    pub fn end_all(&self) {}
}
