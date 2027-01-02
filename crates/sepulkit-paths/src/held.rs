//! Where something that's open really is. Programs of strangers can turn a folder into a link at any moment, so in there,
//! nothing else counts.
#![allow(unsafe_code)]

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    GetFinalPathNameByHandleW,
};

use crate::{is_in, without_prefix};

/// Fails if an open file isn't what's at this path without links. Somebody may have turned a folder into a link after it
/// was checked where the path leads.
pub fn check_place(file: &File, path: &Path) -> io::Result<()> {
    let real = place_of(file)?;
    match is_in(&real, path) && is_in(path, &real) {
        true => Ok(()),
        false => Err(io::Error::other(
            "this leads somewhere else since a moment ago",
        )),
    }
}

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
                return Ok(without_prefix(name.into()));
            }
            // It didn't fit, and this is how much it needs.
            length => name.resize(length, 0),
        }
    }
}

/// As long as this is open, nobody can rename or delete the folder, and none of those above it either. Fails if it isn't
/// there without links.
pub fn hold(folder: &Path) -> io::Result<File> {
    let held = OpenOptions::new()
        // The least that counts as using it.
        .access_mode(FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)?;
    check_place(&held, folder)?;
    Ok(held)
}
