#![allow(unsafe_code)]

use std::{
    fs::{Metadata, OpenOptions},
    io, mem,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, Prefix},
    ptr::null_mut,
};

use sepulkit_paths::with_prefix;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
    FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileIdInfo, FileStandardInfo,
    GetDiskFreeSpaceExW, GetDriveTypeW, GetFileInformationByHandleEx, GetLogicalDrives,
    SetFileAttributesW,
};

use super::Look;

pub fn look(path: &Path) -> io::Result<Look> {
    let mut options = OpenOptions::new();
    // That also works while another program doesn't share the file with anybody.
    options.access_mode(FILE_READ_ATTRIBUTES);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    let file = options.open(path)?;
    let (mut identity, mut standard) = (FILE_ID_INFO::default(), FILE_STANDARD_INFO::default());
    for (kind, place, size) in [
        (
            FileIdInfo,
            (&raw mut identity).cast(),
            mem::size_of_val(&identity),
        ),
        (
            FileStandardInfo,
            (&raw mut standard).cast(),
            mem::size_of_val(&standard),
        ),
    ] {
        // SAFETY: The file is open, and the size is that of the place to write to.
        check(unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), kind, place, size as u32)
        })?;
    }
    Ok(Look {
        drive: identity.VolumeSerialNumber,
        number: u128::from_le_bytes(identity.FileId.Identifier),
        names: standard.NumberOfLinks.into(),
    })
}

/// Whether its content is on this computer.
pub fn is_here(about: &Metadata) -> bool {
    const AWAY: u32 = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    about.file_attributes() & AWAY == 0
}

/// How much is free on a drive, and how large it is.
pub fn space(folder: &Path) -> io::Result<(u64, u64)> {
    let folder = with_zero(folder);
    let (mut free, mut all) = (0, 0);
    // SAFETY: The path ends in a zero, the places to write to are valid, and the last one may be null.
    check(unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, &mut all, null_mut()) })?;
    Ok((free, all))
}

/// The letter of the drive in a path.
pub fn letter(path: &Path) -> Option<u8> {
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(letter.to_ascii_uppercase())
            }
            _ => None,
        },
        _ => None,
    }
}

pub fn has_drive(letter: u8) -> bool {
    // SAFETY: It has no requirements.
    unsafe { GetLogicalDrives() >> (letter - b'A') & 1 == 1 }
}

/// Whether it's neither in the network nor something that somebody takes along.
pub fn is_built_in(top: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: The path ends in a zero.
    unsafe { GetDriveTypeW(with_zero(top).as_ptr()) == DRIVE_FIXED }
}

/// Most people don't want to see such a folder, just as the recycle bin.
pub fn hide(folder: &Path) -> io::Result<()> {
    // SAFETY: The path ends in a zero.
    check(unsafe { SetFileAttributesW(with_zero(folder).as_ptr(), FILE_ATTRIBUTE_HIDDEN) })
}

fn with_zero(path: &Path) -> Vec<u16> {
    with_prefix(path).encode_wide().chain([0]).collect()
}

fn check(result: i32) -> io::Result<()> {
    match result {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
