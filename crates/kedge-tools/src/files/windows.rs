#![allow(unsafe_code)]

use std::{
    ffi::OsStr,
    fs::{File, Metadata, OpenOptions},
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
        ERROR_USER_MAPPED_FILE, GENERIC_READ, GENERIC_WRITE,
    },
    Security::{DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, SetKernelObjectSecurity},
    Storage::FileSystem::{
        DELETE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_SYSTEM,
        FILE_BASIC_INFO, FILE_DISPOSITION_FLAG_ON_CLOSE, FILE_DISPOSITION_INFO_EX,
        FILE_FLAG_DELETE_ON_CLOSE, FILE_INFO_BY_HANDLE_CLASS, FILE_RENAME_INFO, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FileBasicInfo, FileDispositionInfoEx, FileRenameInfoEx, READ_CONTROL,
        SetFileInformationByHandle, WRITE_DAC,
    },
};

/// Flags of `FILE_RENAME_INFO`. With the second one, it doesn't matter that others still have the
/// old file open, as long as they've agreed to it being deleted.
const REPLACE_IF_EXISTS: u32 = 1;
const POSIX_SEMANTICS: u32 = 2;

/// A new file that isn't in its place yet. Windows deletes it when this is dropped, and also when
/// this process is killed.
pub struct Draft {
    file: File,
    is_kept: bool,
}

impl Draft {
    pub fn new(folder: &Path, name: &OsStr, _is_private: bool) -> io::Result<Draft> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE | WRITE_DAC)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(folder.join(super::temporary_name(name)))?;
        Ok(Draft {
            file,
            is_kept: false,
        })
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn copy_permissions(&self, path: &Path, old: &Metadata) -> io::Result<()> {
        // Without asking for the content, because then the virus scanner would look at it first.
        let old_file = OpenOptions::new().access_mode(READ_CONTROL).open(path)?;
        let wanted = access_list(&old_file)?;
        // Usually both have inherited the same from their folder.
        if access_list(&self.file)? != wanted {
            // SAFETY: The handle is open, and `wanted` is what Windows gave us for another file.
            check(unsafe {
                SetKernelObjectSecurity(
                    self.file.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    wanted.as_ptr().cast_mut().cast(),
                )
            })?;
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

    /// Can be tried again if it fails.
    pub fn put_in_place(&mut self, path: &Path) -> io::Result<()> {
        if !self.is_kept {
            // From here until the end of this function, a killed process leaves the draft behind.
            // It's complete by now.
            self.set(
                FileDispositionInfoEx,
                &FILE_DISPOSITION_INFO_EX {
                    Flags: FILE_DISPOSITION_FLAG_ON_CLOSE,
                },
            )?;
            self.is_kept = true;
        }
        // The name follows directly after the structure, which has room for one character.
        let name = crate::paths::with_prefix(path);
        let name: Vec<u16> = name.encode_wide().chain([0]).collect();
        let start = offset_of!(FILE_RENAME_INFO, FileName);
        let size = start + name.len() * size_of::<u16>();
        let mut buffer = vec![0u64; size.div_ceil(size_of::<u64>()).max(4)];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: The buffer is large enough for the structure and the name, and aligned for both.
        unsafe {
            (*info).Anonymous.Flags = REPLACE_IF_EXISTS | POSIX_SEMANTICS;
            (*info).FileNameLength = ((name.len() - 1) * size_of::<u16>()) as u32;
            let place = (&raw mut (*info).FileName).cast::<u16>();
            place.copy_from_nonoverlapping(name.as_ptr(), name.len());
        }
        // SAFETY: The handle is open. Pointer and size describe `buffer`.
        check(unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileRenameInfoEx,
                info.cast(),
                size_of_val(&*buffer) as u32,
            )
        })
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
