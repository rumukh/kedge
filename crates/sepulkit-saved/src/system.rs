//! What each system has to say about files and drives.

use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{hide, is_here, look, space};
#[cfg(windows)]
pub use windows::{hide, is_here, look, space};

/// Which file is behind a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub drive: u64,
    pub number: u128,
    /// How many names it has.
    pub names: u64,
}

/// Tells drives apart. A test has its own ones.
pub trait Drives: Send + Sync {
    /// A number for the drive that this is on.
    fn number(&self, path: &Path) -> io::Result<u64> {
        Ok(look(path)?.drive)
    }

    /// The top of the drive that this is on, if it's built into this computer.
    fn top(&self, path: &Path) -> Option<PathBuf>;

    /// The tops of all of them.
    fn tops(&self) -> Vec<PathBuf>;

    /// How many bytes are free on the drive that a folder is on, and how many it has.
    fn space(&self, folder: &Path) -> io::Result<(u64, u64)> {
        space(folder)
    }
}

pub struct RealDrives;

/// On Unix, the top of another drive mostly belongs to root.
#[cfg(unix)]
impl Drives for RealDrives {
    fn top(&self, _: &Path) -> Option<PathBuf> {
        None
    }

    fn tops(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

#[cfg(windows)]
impl Drives for RealDrives {
    fn top(&self, path: &Path) -> Option<PathBuf> {
        let top = PathBuf::from(format!("{}:\\", windows::letter(path)? as char));
        // Another drive can also be in one of its folders.
        let is_same = look(&top).ok()?.drive == look(path).ok()?.drive;
        (is_same && windows::is_built_in(&top)).then_some(top)
    }

    fn tops(&self) -> Vec<PathBuf> {
        let letters = (b'A'..=b'Z').filter(|letter| windows::has_drive(*letter));
        let tops = letters.map(|letter| PathBuf::from(format!("{}:\\", letter as char)));
        tops.filter(|top| windows::is_built_in(top)).collect()
    }
}
