#![allow(unsafe_code)]

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
        ERROR_LOCK_VIOLATION, ERROR_NOT_SUPPORTED, ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE,
        GENERIC_READ, GENERIC_WRITE,
    },
    Security::{DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, SetKernelObjectSecurity},
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_SYSTEM,
        FILE_BASIC_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_INFO_BY_HANDLE_CLASS, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TRAVERSE, FileBasicInfo, FileDispositionInfo, FileRenameInfo,
        FileRenameInfoEx, GetFinalPathNameByHandleW, READ_CONTROL, SetFileInformationByHandle,
        WRITE_DAC,
    },
};

use crate::paths;

/// Flags of `FILE_RENAME_INFO`. With the second one, it doesn't matter that others still have the
/// old file open, as long as they've agreed to it being deleted.
const REPLACE_IF_EXISTS: u32 = 1;
const POSIX_SEMANTICS: u32 = 2;

/// A new file that isn't in its place yet. Until then, Windows deletes it when it's closed, also
/// because this process was killed. Only at the very beginning and at the very end there are a few
/// microseconds in which it would stay, empty or complete. [`stay`](Self::stay) makes that longer.
///
/// On a busy disk, the beginning can take longer, too. `FILE_FLAG_DELETE_ON_CLOSE` would close that gap, but it has to
/// be taken back before the end. Many file systems can't do that, and if one only said that it has, it would delete the
/// file that was just replaced. That would be much worse than an empty one next to it.
pub struct Draft {
    file: File,
    path: PathBuf,
    /// Whether it outlives this process. Once it's in its place, that has to be so.
    stays: bool,
    is_in_place: bool,
}

impl Draft {
    /// The folder must be real. As long as the draft is there, nobody can rename it or one above it, so the path still
    /// leads there when the draft is put in its place.
    pub fn new(folder: &Path, name: &OsStr, _is_private: bool) -> io::Result<Draft> {
        let path = folder.join(super::temporary_name(name));
        let create = |access| {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE | access)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .open(&path)
        };
        let file = match create(WRITE_DAC) {
            // Network shares may allow everything except for changing permissions.
            Err(problem) if problem.kind() == io::ErrorKind::PermissionDenied => create(0)?,
            result => result?,
        };
        let draft = Draft {
            file,
            path,
            stays: false,
            is_in_place: false,
        };
        draft.keep(false)?;
        check_place(&draft.file, &draft.path)?;
        Ok(draft)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// From now on, it's still there if this process is killed.
    pub fn stay(&mut self) -> io::Result<()> {
        self.keep(true)?;
        self.stays = true;
        Ok(())
    }

    /// Whether the file stays when it's closed. There's a newer way to do this, but only NTFS
    /// knows it.
    fn keep(&self, stays: bool) -> io::Result<()> {
        self.set(
            FileDispositionInfo,
            &FILE_DISPOSITION_INFO {
                DeleteFile: u8::from(!stays),
            },
        )
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn copy_permissions(&self, path: &Path, old: &Metadata) -> io::Result<()> {
        // Without asking for the content, because then the virus scanner would look at it first.
        let old_file = OpenOptions::new().access_mode(READ_CONTROL).open(path)?;
        match access_list(&old_file) {
            // Usually both have inherited the same from their folder.
            Ok(wanted) if access_list(&self.file)? != wanted => {
                // SAFETY: The handle is open, and `wanted` is what Windows gave us for another
                // file.
                check(unsafe {
                    SetKernelObjectSecurity(
                        self.file.as_raw_handle(),
                        DACL_SECURITY_INFORMATION,
                        wanted.as_ptr().cast_mut().cast(),
                    )
                })?;
            }
            // Not every file system has access lists.
            Err(problem) if !is_unknown(&problem) => return Err(problem),
            _ => {}
        }
        let kept =
            FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
        // Zero leaves something as it is.
        self.set(
            FileBasicInfo,
            &FILE_BASIC_INFO {
                CreationTime: old.creation_time().cast_signed(),
                FileAttributes: old.file_attributes() & kept,
                ..FILE_BASIC_INFO::default()
            },
        )
    }

    /// Can be tried again if it fails. `guard` comes from [`keep_writers_out`].
    pub fn put_in_place(&mut self, path: &Path, guard: Option<File>) -> io::Result<()> {
        // From here until the end of this function, a killed process leaves the draft behind. It's
        // complete by now.
        self.keep(true)?;
        let renamed = self.rename(path, guard);
        self.is_in_place = renamed.is_ok();
        if renamed.is_err() && !self.stays {
            let _ = self.keep(false);
        }
        renamed
    }

    fn rename(&self, path: &Path, guard: Option<File>) -> io::Result<()> {
        // The name follows directly after the structure, which has room for one character.
        let name = paths::with_prefix(path);
        let name: Vec<u16> = name.encode_wide().chain([0]).collect();
        let start = offset_of!(FILE_RENAME_INFO, FileName);
        let size = start + name.len() * size_of::<u16>();
        let mut buffer = vec![0u64; size.div_ceil(size_of::<u64>()).max(4)];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: The buffer is large enough for the structure and the name, and aligned for both.
        unsafe {
            (*info).FileNameLength = ((name.len() - 1) * size_of::<u16>()) as u32;
            let place = (&raw mut (*info).FileName).cast::<u16>();
            place.copy_from_nonoverlapping(name.as_ptr(), name.len());
        }
        let rename = |class, flags| {
            // SAFETY: The structure is still in the buffer. For the older class, the first byte of
            // the flags means that an existing file is replaced.
            unsafe { (*info).Anonymous.Flags = flags };
            // SAFETY: The handle is open. Pointer and size describe `buffer`.
            check(unsafe {
                SetFileInformationByHandle(
                    self.file.as_raw_handle(),
                    class,
                    info.cast(),
                    size_of_val(&*buffer) as u32,
                )
            })
        };
        let renamed = rename(FileRenameInfoEx, REPLACE_IF_EXISTS | POSIX_SEMANTICS);
        if renamed.as_ref().is_err_and(is_unknown) {
            // This way, nobody at all may have the old file open.
            drop(guard);
            return rename(FileRenameInfo, REPLACE_IF_EXISTS);
        }
        renamed
    }

    fn set<T>(&self, class: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> io::Result<()> {
        // SAFETY: The handle is open. Pointer and size describe `info`, whose type belongs to
        // `class`.
        check(unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                class,
                (&raw const *info).cast(),
                size_of::<T>() as u32,
            )
        })
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if self.stays && !self.is_in_place {
            let _ = self.keep(false);
        }
    }
}

/// Fails if an open file isn't what's at this path without links. Somebody may have turned a folder into a link after it
/// was checked where the path leads. Programs of strangers can do that while they run, and then the file could be any
/// other one.
pub fn check_place(file: &File, path: &Path) -> io::Result<()> {
    let real = place_of(file)?;
    match paths::is_in(&real, path) && paths::is_in(path, &real) {
        true => Ok(()),
        false => Err(io::Error::other(
            "this leads somewhere else since a moment ago",
        )),
    }
}

/// Where an open file or folder really is.
fn place_of(file: &File) -> io::Result<PathBuf> {
    let mut name = vec![0; 300];
    loop {
        // SAFETY: The handle is open. Pointer and size describe `name`.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                name.as_mut_ptr(),
                name.len() as u32,
                0,
            )
        };
        match length as usize {
            0 => return Err(io::Error::last_os_error()),
            length if length < name.len() => {
                let name = OsString::from_wide(&name[..length]);
                return Ok(paths::without_prefix(name.into()));
            }
            // It didn't fit, and this is how much it needs.
            length => name.resize(length, 0),
        }
    }
}

/// Makes a folder and those above it that are missing. What's there of the path must be real.
pub fn create_folders(folder: &Path) -> io::Result<()> {
    let missing = folder.ancestors().take_while(|it| !it.is_dir());
    let missing: Vec<_> = missing.collect();
    if missing.is_empty() {
        return Ok(());
    }
    let there = folder.ancestors().nth(missing.len());
    let there = there.ok_or(io::ErrorKind::NotFound)?;
    // None of them can become a link before the next one is made.
    let mut _held = hold(there)?;
    for folder in missing.into_iter().rev() {
        match fs::create_dir(folder) {
            Err(problem) if !folder.is_dir() => return Err(problem),
            _ => _held = hold(folder)?,
        }
    }
    Ok(())
}

/// As long as this is open, nobody can rename or delete the folder, and none of those above it either.
pub fn hold(folder: &Path) -> io::Result<File> {
    let held = super::patiently(|| {
        OpenOptions::new()
            // The least that counts as using it.
            .access_mode(FILE_TRAVERSE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(folder)
    })?;
    check_place(&held, folder)?;
    Ok(held)
}
/// Makes sure that these are still in their places after a power failure.
pub fn settle<'a>(drafts: impl Iterator<Item = &'a Draft>) {
    // Windows writes down in one list what happens to names, and this takes along all of it so far.
    if let Some(last) = drafts.last() {
        let _ = last.file.sync_all();
    }
}

/// Only necessary elsewhere.
pub fn sync_folders<'a>(_: impl Iterator<Item = &'a Path>) {}

/// Who may do what with a file, in the form that Windows uses.
fn access_list(file: &File) -> io::Result<Vec<u8>> {
    let mut size = 256;
    loop {
        let mut list = vec![0; size as usize];
        let mut needed = 0;
        // SAFETY: The handle is open. Pointer and size describe `list`.
        let known = unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                DACL_SECURITY_INFORMATION,
                list.as_mut_ptr().cast(),
                size,
                &mut needed,
            )
        };
        if known != 0 {
            return Ok(list);
        }
        if needed <= size {
            return Err(io::Error::last_os_error());
        }
        size = needed;
    }
}

/// Until this is dropped, nobody can write to the file. It fails if someone may be doing that now.
/// Returns `None` if there's no file.
pub fn keep_writers_out(path: &Path) -> io::Result<Option<File>> {
    let guard = OpenOptions::new()
        // The least that counts as using the file. For more, a virus scanner would look at it.
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(path);
    match guard {
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

pub fn check_writable(path: &Path, metadata: &Metadata) -> io::Result<()> {
    if metadata.permissions().readonly() {
        // Not an error of the system, so that nobody waits for it to pass.
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    OpenOptions::new().write(true).open(path).map(drop)
}

/// Whether a file system doesn't know what it was asked to do. FAT and network shares know less
/// than NTFS.
fn is_unknown(problem: &io::Error) -> bool {
    problem.raw_os_error().is_some_and(|code| {
        [
            ERROR_INVALID_FUNCTION,
            ERROR_INVALID_PARAMETER,
            ERROR_NOT_SUPPORTED,
        ]
        .contains(&code.cast_unsigned())
    })
}

pub fn may_pass(problem: &io::Error) -> bool {
    problem.raw_os_error().is_some_and(|code| {
        [
            ERROR_ACCESS_DENIED,
            ERROR_SHARING_VIOLATION,
            ERROR_LOCK_VIOLATION,
            ERROR_DELETE_PENDING,
            ERROR_USER_MAPPED_FILE,
        ]
        .contains(&code.cast_unsigned())
    })
}

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
