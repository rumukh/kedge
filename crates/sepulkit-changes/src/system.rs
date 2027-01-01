//! What each system does in its own way.
#![cfg_attr(windows, allow(unsafe_code))]

#[cfg(windows)]
use std::os::windows::io::OwnedHandle;
use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    process::{Child, Command},
};

use sepulkit_core::time::Timestamp;

/// Whether what's in this folder is really on another computer.
#[cfg(windows)]
pub fn is_remote(folder: &Path) -> bool {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Component, Prefix},
    };

    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_REMOTE: u32 = 4;
    let Some(Component::Prefix(prefix)) = folder.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {
            let drive = prefix.as_os_str().encode_wide();
            let root: Vec<u16> = drive.chain([u16::from(b'\\'), 0]).collect();
            // SAFETY: The text ends with a zero and outlives the call.
            unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
        }
        // `\\server\share`, and also the Linux on this computer, which is slow from here.
        _ => true,
    }
}

/// Nobody knows that here without asking the other one.
#[cfg(unix)]
pub fn is_remote(_: &Path) -> bool {
    false
}

/// A program with everything that it has started. Dropping this ends what's left of them.
///
/// The `git` that's in the `PATH` on Windows only starts the real one and waits for it. So it's not enough to end that
/// one.
#[cfg(windows)]
pub struct Family(OwnedHandle);

#[cfg(windows)]
impl Family {
    /// Ask right after the start, before it has started anything.
    pub fn of(child: &Child) -> Option<Self> {
        use std::{
            mem::size_of,
            os::windows::io::{AsRawHandle, FromRawHandle},
            ptr::null,
        };

        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        // SAFETY: A job needs neither a name nor attributes.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return None;
        }
        // SAFETY: It's new, and nobody else has it.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: Both handles are open. Pointer and size describe `limits`, and that's what Windows reads for this class.
        let is_in = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
                && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
        };
        is_in.then_some(Self(job))
    }

    pub fn end(&self) {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        // SAFETY: The handle is open. They may all have ended, and that's fine.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }
}

#[cfg(unix)]
pub struct Family(rustix::process::Pid);

#[cfg(unix)]
impl Family {
    pub fn of(child: &Child) -> Option<Self> {
        let id = i32::try_from(child.id()).ok()?;
        rustix::process::Pid::from_raw(id).map(Self)
    }

    /// Only as long as nobody has waited for its end. After that, the number can belong to others.
    pub fn end(&self) {
        // They may all have ended.
        let _ = rustix::process::kill_process_group(self.0, rustix::process::Signal::KILL);
    }
}

/// It shows no window, and lets everybody else go first.
#[cfg(windows)]
pub fn stay_in_background(command: &mut Command) {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
}

#[cfg(unix)]
pub fn stay_in_background(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    // See `Family`.
    command.process_group(0);
}

/// The same for what this thread does meanwhile.
#[cfg(windows)]
pub fn quietly<T>(work: impl FnOnce() -> T) -> T {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL,
    };

    struct Back;

    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: It's about this thread, which certainly exists.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
        }
    }

    // SAFETY: The same.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    let _back = Back;
    work()
}

/// Elsewhere, a thread couldn't take that back.
#[cfg(unix)]
pub fn quietly<T>(work: impl FnOnce() -> T) -> T {
    work()
}

/// The same for systems where that's only possible once it runs.
#[cfg(unix)]
pub fn take_it_easy(child: &Child) {
    let id = i32::try_from(child.id()).ok();
    if let Some(id) = id.and_then(rustix::process::Pid::from_raw) {
        // It may have ended by now.
        let _ = rustix::process::setpriority_process(Some(id), 10);
    }
}

#[cfg(windows)]
pub fn take_it_easy(_: &Child) {}

/// When anything about a file has changed the last time. Programs can choose when it was written, but not this.
#[cfg(windows)]
pub fn changed(path: &Path) -> Option<Timestamp> {
    use std::{
        fs::OpenOptions,
        mem::size_of,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    };

    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FileBasicInfo, GetFileInformationByHandleEx,
    };

    let mut options = OpenOptions::new();
    options.access_mode(FILE_READ_ATTRIBUTES);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(path).ok()?;
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: The handle is open. Pointer and size describe `info`, and that's what Windows writes for this class.
    let known = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    let time = info.ChangeTime.max(info.LastWriteTime);
    (known != 0).then(|| from_windows(time)).flatten()
}

/// From units of 100 ns since 1601.
#[cfg(windows)]
fn from_windows(time: i64) -> Option<Timestamp> {
    const FROM_1601_TO_1970: i64 = 11_644_473_600 * 10_000_000;
    let millis = time.checked_sub(FROM_1601_TO_1970)? / 10_000;
    u64::try_from(millis).ok().map(Timestamp)
}

#[cfg(unix)]
pub fn changed(path: &Path) -> Option<Timestamp> {
    use std::os::unix::fs::MetadataExt;

    let about = fs::symlink_metadata(path).ok()?;
    let time = |seconds: i64, nanos: i64| {
        let millis = seconds.checked_mul(1_000)? + nanos / 1_000_000;
        u64::try_from(millis).ok().map(Timestamp)
    };
    let changed = time(about.ctime(), about.ctime_nsec());
    changed.max(time(about.mtime(), about.mtime_nsec()))
}

/// When each of these files in a folder was written. Windows tells that for all of them at once.
#[cfg(windows)]
pub fn written_in<'a>(folder: &Path, files: &BTreeSet<&'a str>) -> Vec<(&'a str, Timestamp)> {
    if files.is_empty() {
        return Vec::new();
    }
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter_map(|entry| {
        let name = entry.file_name();
        let name = *files.get(name.to_str()?)?;
        let written = entry.metadata().ok()?.modified().ok()?;
        Some((name, written.into()))
    })
    .collect()
}

#[cfg(unix)]
pub fn written_in<'a>(folder: &Path, files: &BTreeSet<&'a str>) -> Vec<(&'a str, Timestamp)> {
    let written = |name: &&'a str| {
        let about = fs::symlink_metadata(folder.join(name)).ok()?;
        Some((*name, about.modified().ok()?.into()))
    };
    files.iter().filter_map(written).collect()
}
