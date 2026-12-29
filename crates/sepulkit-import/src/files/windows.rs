//! Opens files, and finds out when another program needs one of them.

#![allow(unsafe_code)]

use std::{
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr,
};

use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_COMPLETE_IF_OPLOCKED, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
        },
    },
    Win32::{
        Foundation::{
            ERROR_IO_PENDING, ERROR_SHARING_VIOLATION, GetLastError, INVALID_HANDLE_VALUE,
            RtlNtStatusToDosError, UNICODE_STRING, WAIT_OBJECT_0,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::{DeviceIoControl, IO_STATUS_BLOCK, OVERLAPPED},
            Ioctl::{
                FSCTL_REQUEST_OPLOCK, OPLOCK_LEVEL_CACHE_HANDLE, OPLOCK_LEVEL_CACHE_READ,
                REQUEST_OPLOCK_INPUT_BUFFER, REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
                REQUEST_OPLOCK_OUTPUT_BUFFER,
            },
            Threading::{CreateEventW, WaitForSingleObject},
        },
    },
};

/// Says that we'll ask for the lock right away, so that nobody can come in between. From
/// `winbase.h`, because `windows-sys` doesn't have it.
const FILE_FLAG_OPEN_REQUIRING_OPLOCK: u32 = 0x0004_0000;

/// The error if another program doesn't share a file.
const NOT_SHARED: i32 = ERROR_SHARING_VIOLATION.cast_signed();

/// Opens a file to read it, with a guard if there can be one. The file has to go before its guard.
pub fn open(path: &Path) -> io::Result<(Option<Guard>, File)> {
    let guarded = Guard::new(path).and_then(|guard| match guard.open() {
        Ok(file) => Some(Ok((Some(guard), file))),
        // Once it's shared again, it should have a guard, too.
        Err(error) if error.raw_os_error() == Some(NOT_SHARED) => Some(Err(error)),
        // By now, there may be another file with this name.
        Err(_) => None,
    });
    // On Windows, Rust allows every kind of sharing unless it's told otherwise.
    guarded.unwrap_or_else(|| Ok((None, File::open(path)?)))
}

/// An opportunistic lock. In spite of its name, it doesn't lock anything, on the contrary. If
/// another program wants to replace, move or delete the file, Windows no longer refuses that, but
/// lets the program wait until we have closed the file. Programs that build a search index use
/// the same. Others can read and write as always.
///
/// Whoever has one has to look at [`Guard::is_wanted`] often, and must not keep it for long.
pub struct Guard {
    /// `None` only at the very end.
    file: Option<OwnedHandle>,
    /// Is set when Windows answers the request, which means that someone needs the file.
    event: OwnedHandle,
    /// Windows writes into this when it answers, so it must neither move nor be freed before.
    request: Box<Request>,
}

#[derive(Default)]
struct Request {
    overlapped: OVERLAPPED,
    answer: REQUEST_OPLOCK_OUTPUT_BUFFER,
}

impl Guard {
    /// `None` if there can't be one, for example because this file system doesn't have such
    /// locks. Then all we can do is to be quick.
    pub fn new(path: &Path) -> Option<Self> {
        let name = wide(path);
        // SAFETY: `name` ends with a zero and lives until the call returns. The other pointers
        // may be null.
        let file = unsafe {
            CreateFileW(
                name.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | FILE_FLAG_OPEN_REQUIRING_OPLOCK,
                ptr::null_mut(),
            )
        };
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: the handle is valid, and nobody else has it.
        let file = unsafe { OwnedHandle::from_raw_handle(file) };
        // SAFETY: both pointers may be null.
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return None;
        }
        // SAFETY: the handle is valid, and nobody else has it.
        let event = unsafe { OwnedHandle::from_raw_handle(event) };

        let mut request = Box::new(Request::default());
        request.overlapped.hEvent = event.as_raw_handle();
        let question = REQUEST_OPLOCK_INPUT_BUFFER {
            StructureVersion: 1,
            StructureLength: size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u16,
            RequestedOplockLevel: OPLOCK_LEVEL_CACHE_READ | OPLOCK_LEVEL_CACHE_HANDLE,
            Flags: REQUEST_OPLOCK_INPUT_FLAG_REQUEST,
        };
        // SAFETY: all sizes are right. Windows reads `question` before the call returns, and
        // writes into `request` later. That one is only freed once Windows has done so.
        let is_answered = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_REQUEST_OPLOCK,
                (&raw const question).cast(),
                size_of::<REQUEST_OPLOCK_INPUT_BUFFER>() as u32,
                (&raw mut request.answer).cast(),
                size_of::<REQUEST_OPLOCK_OUTPUT_BUFFER>() as u32,
                ptr::null_mut(),
                &raw mut request.overlapped,
            )
        } != 0;
        // SAFETY: this only reads a number.
        let is_pending = !is_answered && unsafe { GetLastError() } == ERROR_IO_PENDING;
        if !is_pending {
            // Then Windows doesn't touch `request` any more, and nobody would ever set the event.
            return None;
        }
        Some(Self {
            file: Some(file),
            event,
            request,
        })
    }

    /// Opens the file itself.
    ///
    /// If another program doesn't share it, [`File::open`] wouldn't fail, but wait until nobody has
    /// a guard any more. So we would wait for ourselves.
    fn open(&self) -> io::Result<File> {
        let guard = self.file.as_ref();
        // Without a name, it's the same file.
        let name = UNICODE_STRING::default();
        let place = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: guard.map_or(ptr::null_mut(), AsRawHandle::as_raw_handle),
            ObjectName: &raw const name,
            ..Default::default()
        };
        let mut file = ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: all pointers are valid until the call returns.
        let result = unsafe {
            NtOpenFile(
                &raw mut file,
                FILE_GENERIC_READ,
                &raw const place,
                &raw mut status,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_COMPLETE_IF_OPLOCKED | FILE_SYNCHRONOUS_IO_NONALERT,
            )
        };
        if result < 0 {
            // SAFETY: this only looks up a number.
            let error = unsafe { RtlNtStatusToDosError(result) };
            return Err(io::Error::from_raw_os_error(error.cast_signed()));
        }
        // SAFETY: the handle is valid, and nobody else has it.
        Ok(unsafe { File::from_raw_handle(file) })
    }

    /// Whether someone waits for us to close the file. It's also true if someone has written to
    /// it, and then the guard has no effect any more.
    pub fn is_wanted(&self) -> bool {
        self.wait(0)
    }

    fn wait(&self, millis: u32) -> bool {
        // SAFETY: the handle is valid as long as `self` is there.
        unsafe { WaitForSingleObject(self.event.as_raw_handle(), millis) == WAIT_OBJECT_0 }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Windows answers now at the latest.
        self.file = None;
        if !self.wait(10_000) {
            // That never happens. But if it did, some memory would be a small price.
            std::mem::forget(std::mem::take(&mut self.request));
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Rust itself has a better way that always works.
#[cfg(test)]
pub fn replace_like_most_programs(new: &Path, path: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MoveFileExW};

    let (new, path) = (wide(new), wide(path));
    // SAFETY: both end with a zero and live until the call returns.
    match unsafe { MoveFileExW(new.as_ptr(), path.as_ptr(), MOVEFILE_REPLACE_EXISTING) } {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::windows::fs::OpenOptionsExt,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use super::{super::patiently, *};

    #[test]
    fn a_guard_tells_when_someone_needs_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let (path, new) = (folder.path().join("a"), folder.path().join("b"));
        let start = Instant::now();
        loop {
            fs::write(&path, "old").unwrap();
            fs::write(&new, "new").unwrap();
            let (guard, file) = open(&path).unwrap();
            let guard = guard.expect("NTFS has such locks");
            assert!(!guard.is_wanted());
            let result = thread::scope(|scope| {
                let other = scope.spawn(|| replace_like_most_programs(&new, &path));
                while !guard.is_wanted() && !other.is_finished() {
                    thread::sleep(Duration::from_millis(1));
                }
                drop(file);
                drop(guard);
                other.join().unwrap()
            });
            // A virus scanner can have it open, too.
            if result.is_ok() || start.elapsed() > Duration::from_secs(10) {
                result.unwrap();
                break;
            }
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");

        let guard = Guard::new(&path).unwrap();
        fs::OpenOptions::new().append(true).open(&path).unwrap();
        assert!(!guard.is_wanted());
        fs::write(&path, "others can write").unwrap();
        assert!(Guard::new(&folder.path().join("nothing")).is_none());
    }

    /// Not every file can have one. Then it has to be quick all the same.
    #[test]
    fn without_a_guard_nobody_waits() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        fs::write(&path, "text").unwrap();
        let file = File::options().read(true).write(true).open(&path).unwrap();
        // SQLite has such locks on its files.
        file.lock_shared().unwrap();
        let start = Instant::now();
        assert!(Guard::new(&path).is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn a_file_that_isnt_shared_is_an_error() {
        // If something is wrong, removing it would wait as well.
        let folder = tempfile::tempdir().unwrap().keep();
        let path = folder.join("a");
        fs::write(&path, "text").unwrap();
        // A virus scanner can have it open, too.
        let alone = patiently(|| File::options().read(true).share_mode(0).open(&path));
        let (say, opened) = mpsc::channel();
        thread::spawn(move || say.send(open(&path).map(drop)));
        let opened = opened.recv_timeout(Duration::from_secs(10));
        let error = opened.expect("it waits for itself").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(NOT_SHARED));
        drop(alone);
        let _ = fs::remove_dir_all(folder);
    }
}
