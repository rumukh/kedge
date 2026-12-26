use std::{
    ffi::{CString, OsStr, OsString},
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt, fchown},
    path::{Path, PathBuf},
};

use rustix::fs::{XattrFlags, fgetxattr, flistxattr, fsetxattr};

/// A new file that isn't in its place yet. It goes away when this is dropped.
///
/// On Linux it has no name at first, so it also goes away when this process is killed. Not every
/// file system can do that. Where it can't, a killed process may leave the draft behind.
pub struct Draft {
    file: File,
    folder: PathBuf,
    temporary: OsString,
    has_name: bool,
}

impl Draft {
    /// `is_private` hides the content from others until the right permissions are set.
    pub fn new(folder: &Path, name: &OsStr, is_private: bool) -> io::Result<Draft> {
        let mode = if is_private { 0o600 } else { 0o666 };
        let temporary = super::temporary_name(name);
        #[cfg(target_os = "linux")]
        if let Ok(file) = nameless(folder, mode) {
            return Ok(Draft {
                file,
                folder: folder.into(),
                temporary,
                has_name: false,
            });
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(folder.join(&temporary))?;
        Ok(Draft {
            file,
            folder: folder.into(),
            temporary,
            has_name: true,
        })
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    pub fn copy_permissions(&self, path: &Path, old: &Metadata) -> io::Result<()> {
        // Only root can give a file away, but everyone can choose among their own groups.
        let _ = fchown(&self.file, None, Some(old.gid()));
        let _ = fchown(&self.file, Some(old.uid()), None);
        self.file.set_permissions(old.permissions())?;
        // Access lists are extended attributes, too. Some attributes belong to the system and
        // can't be set, and that's fine.
        if let Ok(old_file) = File::open(path) {
            for name in attributes(&old_file) {
                if let Some(value) = attribute(&old_file, &name) {
                    let _ = fsetxattr(&self.file, &name, &value, XattrFlags::empty());
                }
            }
        }
        Ok(())
    }

    /// Can be tried again if it fails.
    pub fn put_in_place(&mut self, path: &Path, _guard: Option<File>) -> io::Result<()> {
        let temporary = self.folder.join(&self.temporary);
        #[cfg(target_os = "linux")]
        if !self.has_name {
            // From here until the end of this function, a killed process leaves the draft behind.
            // It's complete by now.
            give_name(&self.file, &temporary)?;
            self.has_name = true;
        }
        fs::rename(&temporary, path)?;
        self.has_name = false;
        Ok(())
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if self.has_name {
            let _ = fs::remove_file(self.folder.join(&self.temporary));
        }
    }
}

#[cfg(target_os = "linux")]
fn nameless(folder: &Path, mode: u32) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};

    let flags = OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC;
    let file = openat(CWD, folder, flags, Mode::from_raw_mode(mode))?;
    Ok(file.into())
}

#[cfg(target_os = "linux")]
fn give_name(file: &File, path: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    use rustix::fs::{AtFlags, CWD, linkat};

    let nameless = format!("/proc/self/fd/{}", file.as_raw_fd());
    linkat(CWD, nameless, CWD, path, AtFlags::SYMLINK_FOLLOW)?;
    Ok(())
}

fn attributes(file: &File) -> Vec<CString> {
    let mut names = vec![0; 64 * 1024];
    let length = flistxattr(file, &mut names).unwrap_or(0);
    names[..length]
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .filter_map(|name| CString::new(name).ok())
        .collect()
}

fn attribute(file: &File, name: &CString) -> Option<Vec<u8>> {
    let mut value = vec![0; 64 * 1024];
    let length = fgetxattr(file, name, &mut value).ok()?;
    value.truncate(length);
    Some(value)
}

/// Only Windows can do that.
pub fn keep_writers_out(_: &Path) -> io::Result<Option<File>> {
    Ok(None)
}

pub fn check_writable(path: &Path, metadata: &Metadata) -> io::Result<()> {
    // The permissions mean nothing to root.
    if metadata.mode() & 0o222 == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match OpenOptions::new().write(true).open(path) {
        // A program that's running can't be changed, but it can be replaced.
        Err(problem) if problem.kind() != io::ErrorKind::ExecutableFileBusy => Err(problem),
        _ => Ok(()),
    }
}

/// Nobody can lock a file here in a way that stops others.
pub fn may_pass(_: &io::Error) -> bool {
    false
}
