//! What each system does in its own way.
#![cfg_attr(windows, allow(unsafe_code))]

use std::{collections::BTreeSet, fs, path::Path};

use sepulkit_core::time::Timestamp;

use crate::look::Times;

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

/// Lets everybody else go first while this thread does something.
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

/// When anything about a file has changed the last time, and when it was made.
pub fn times(path: &Path) -> Times {
    let about = fs::symlink_metadata(path).ok();
    Times {
        changed: changed(path),
        born: about.and_then(|about| about.created().ok()).map(Into::into),
    }
}

/// Programs can choose when a file was written, but not this, with one exception: on Windows, a copy has this time from its
/// original.
#[cfg(windows)]
fn changed(path: &Path) -> Option<Timestamp> {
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
fn changed(path: &Path) -> Option<Timestamp> {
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
