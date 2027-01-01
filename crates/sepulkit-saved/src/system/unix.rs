use std::{
    fs::{self, Metadata},
    io,
    os::unix::fs::MetadataExt,
    path::Path,
};

use super::Look;

pub fn look(path: &Path) -> io::Result<Look> {
    let about = fs::symlink_metadata(path)?;
    Ok(Look {
        drive: about.dev(),
        number: about.ino().into(),
        names: about.nlink(),
    })
}

/// Whether its content is on this computer.
pub fn is_here(about: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        // iCloud has taken it off this Mac.
        const SF_DATALESS: u32 = 0x4000_0000;
        std::os::macos::fs::MetadataExt::st_flags(about) & SF_DATALESS == 0
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = about;
        true
    }
}

/// How much is free on a drive, and how large it is.
pub fn space(folder: &Path) -> io::Result<(u64, u64)> {
    let disk = rustix::fs::statvfs(folder)?;
    Ok((disk.f_bavail * disk.f_frsize, disk.f_blocks * disk.f_frsize))
}

/// The dot in its name does that.
pub fn hide(_: &Path) -> io::Result<()> {
    Ok(())
}
