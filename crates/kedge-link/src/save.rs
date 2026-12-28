//! Small files that several programs of the same user read and change.
//!
//! Whenever the power fails, either the old or the new content is there. Nobody but the user can
//! read them.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
    thread,
    time::Duration,
};

use uuid::Uuid;

/// Held by whoever changes the files it's for. Others wait for it.
pub struct Lock(#[expect(dead_code, reason = "closing it unlocks it")] File);

/// Waits until no other program changes this file. Reading it is always possible. Blocks.
pub fn lock(path: &Path) -> io::Result<Lock> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    let file = only_for_user(&mut options).open(path.with_extension("lock"))?;
    file.lock()?;
    Ok(Lock(file))
}

/// Only call this with the [`lock`], or if nobody else ever writes this file. Blocks until the disk
/// has it.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    // Always the same name. So if a program ends here, the next one takes care of it.
    let new = path.with_extension("new");
    let mut options = OpenOptions::new();
    write(
        &new,
        options.write(true).create(true).truncate(true),
        content,
    )?;
    rename(&new, path).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })?;
    path.parent().into_iter().for_each(sync_folder);
    Ok(())
}

/// Without this, a file can be gone after a power cut, or the old one is back. Windows takes care of
/// it by itself. Some disks can't do it. That's no reason to say that nothing has changed, because
/// everybody already sees the new file.
fn sync_folder(folder: &Path) {
    #[cfg(unix)]
    if let Err(error) = File::open(folder).and_then(|folder| folder.sync_all()) {
        tracing::warn!(%error, folder = %folder.display(), "a change may not survive a power cut");
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// Makes sure that the disk knows the whole way from a folder to a file in it. Blocks.
pub fn sync_way(from: &Path, to: &Path) {
    let folders = to.ancestors().skip(1);
    let folders = folders.take_while(|folder| folder.starts_with(from));
    folders.for_each(sync_folder);
}

/// Waits a moment if a virus scanner or a backup is just looking at one of the two. Blocks.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(_) if cfg!(windows) && tries < 50 => {
                tries += 1;
                thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

/// Returns false if the file exists already. Then it stays as it is. Blocks until the disk has it.
pub fn create(path: &Path, content: &[u8]) -> io::Result<bool> {
    let new = path.with_extension(format!("{}.new", Uuid::now_v7().simple()));
    let mut options = OpenOptions::new();
    write(&new, options.write(true).create_new(true), content)?;
    // Unlike renaming, this never replaces anything, and nobody sees half a file.
    let created = match fs::hard_link(&new, path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        // Not every disk can do that.
        Err(_) if !path.exists() => {
            let mut options = OpenOptions::new();
            write(path, options.write(true).create_new(true), content).map(|()| true)
        }
        Err(_) => Ok(false),
    };
    let _ = fs::remove_file(&new);
    let created = created?;
    path.parent().into_iter().for_each(sync_folder);
    Ok(created)
}

fn write(path: &Path, options: &mut OpenOptions, content: &[u8]) -> io::Result<()> {
    let mut file = only_for_user(options).open(path)?;
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

/// On Windows, the rules of the folder count.
fn only_for_user(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_exists_is_only_replaced_on_purpose() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.json");
        let read = || fs::read_to_string(&path).unwrap();

        assert!(create(&path, b"first").unwrap());
        assert!(!create(&path, b"second").unwrap());
        assert_eq!(read(), "first");
        replace(&path, b"third").unwrap();
        assert_eq!(read(), "third");

        let left: Vec<_> = fs::read_dir(folder.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "nothing stays behind: {left:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn several_programs_change_a_file_one_after_the_other() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("count");
        replace(&path, b"0").unwrap();
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        let _lock = lock(&path).unwrap();
                        let count: u32 = fs::read_to_string(&path).unwrap().parse().unwrap();
                        replace(&path, (count + 1).to_string().as_bytes()).unwrap();
                    }
                });
            }
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), "40");
    }
}
