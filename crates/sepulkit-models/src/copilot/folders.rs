//! Changes to folders. All of them block.

use std::{fs, io, path::Path, thread, time::Duration};

/// Creates a folder that only this user can open. On Windows, that's true for the whole profile.
pub(super) fn create_private(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Moves a folder to a place where there's nothing yet.
pub(super) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    patiently(|| {
        if to.exists() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        fs::rename(from, to)
    })
}

/// Removes a folder, if it's there.
pub(super) fn remove(folder: &Path) -> io::Result<()> {
    patiently(|| match fs::remove_dir_all(folder) {
        Err(reason) if reason.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    })
}

/// On Windows, a folder can't be changed while another program is looking into it, such as a
/// virus scanner. So this tries for a few seconds.
fn patiently(change: impl Fn() -> io::Result<()>) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const NOT_EMPTY: i32 = 145;
    for _ in 0..50 {
        match change() {
            Err(reason)
                if cfg!(windows)
                    && matches!(
                        reason.raw_os_error(),
                        Some(ACCESS_DENIED | SHARING_VIOLATION | NOT_EMPTY)
                    ) =>
            {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
    change()
}
