//! Files, with other programs around that hold on to them for a moment.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// How long a virus scanner or a backup may keep us from a file.
const PATIENCE: Duration = Duration::from_secs(10);

/// Tries again for a while if something else is using the file, or if a program can't start at the
/// moment.
pub fn retry<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(5);
    loop {
        match action() {
            Err(error) if is_in_use(&error) && start.elapsed() < PATIENCE => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(250));
            }
            result => return result,
        }
    }
}

/// Whether that can go away by itself: access denied, open or locked by another program, a folder
/// that isn't empty yet, a file that's just being deleted, or a program that's still in memory. On
/// Unix, a program can't start while another process that's just being created still has it open.
///
/// Windows says 5 or 299 if somebody ends a program while it's just starting, and 5 if this process
/// is being ended itself. In that case, it's gone before anybody hears of the failure.
pub fn is_in_use(error: &io::Error) -> bool {
    match cfg!(windows) {
        true => matches!(
            error.raw_os_error(),
            Some(5 | 32 | 33 | 145 | 299 | 303 | 1224)
        ),
        false => error.kind() == io::ErrorKind::ExecutableFileBusy,
    }
}

/// Makes sure that new names in a folder survive a power cut. Windows has no such call, and NTFS
/// takes care of it.
pub fn sync_folder(folder: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// Either the old or the new content is there, whenever the power fails.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = retry(|| File::create(&new))?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);
    retry(|| fs::rename(&new, path))
}

/// Puts a new program where an old one is, unless that one is running. There's no moment without
/// any.
pub fn replace_program(new: &Path, old: &Path) -> io::Result<()> {
    const MOMENT: Duration = Duration::from_millis(500);
    let start = Instant::now();
    loop {
        match fs::rename(new, old) {
            Err(error) if is_in_use(&error) && start.elapsed() < MOMENT => {
                thread::sleep(Duration::from_millis(50));
            }
            renamed => return renamed.and_then(|()| sync_folder(old.parent().unwrap_or(old))),
        }
    }
}

/// Unlike an extension, this doesn't replace the last part of a name such as `0.2.1`.
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(suffix);
    path.into()
}

/// Deletes a folder with everything in it, or nothing at all if somebody uses it. Then it returns
/// false.
pub fn remove_folder(folder: &Path) -> io::Result<bool> {
    let old = match folder.extension().is_some_and(|it| it == "old") {
        true => folder.to_owned(),
        false => {
            // Windows doesn't let anyone rename a folder while a program in it is running. Without
            // this, the other files would already be gone when that turns out.
            let old = with_suffix(folder, ".old");
            match fs::rename(folder, &old) {
                Err(error) if is_in_use(&error) => return Ok(false),
                renamed => renamed?,
            }
            old
        }
    };
    match retry(|| fs::remove_dir_all(&old)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        removed => removed.map(|()| true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_somebody_uses_stays_whole() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("1.2");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a"), "").unwrap();
        fs::write(folder.join("b"), "").unwrap();
        let open = File::open(folder.join("b")).unwrap();
        // Only Windows minds.
        assert_eq!(remove_folder(&folder).unwrap(), !cfg!(windows));
        assert_eq!(folder.join("a").exists(), cfg!(windows));
        drop(open);
        if cfg!(windows) {
            assert!(remove_folder(&folder).unwrap());
        }
        assert_eq!(fs::read_dir(base.path()).unwrap().count(), 0);
    }
}
