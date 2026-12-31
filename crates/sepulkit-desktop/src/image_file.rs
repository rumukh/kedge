//! An image from a conversation as a file, for whatever the user wants to do with it. Its name is
//! from [`name_of_image`](sepulkit_link::files::name_of_image).

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use sepulkit_transcript::pixels::Format;
use uuid::Uuid;

/// Where the copies for other programs are, in the folder of the app.
const LENT: &str = "opened";

/// Nobody knows when another program doesn't need its copy any more.
const KEEP_LENT: Duration = Duration::from_secs(24 * 3_600);

/// Saves an image where the user wants it. If the path has no ending, it gets the right one. Returns
/// where it is, or why that didn't work.
pub fn save(content: &[u8], format: Format, path: PathBuf) -> Result<PathBuf, String> {
    let has_ending = path.extension().is_some();
    let path = match has_ending {
        true => path,
        false => path.with_extension(format.ending()),
    };
    let written = match has_ending {
        true => replace(&path, content),
        // Nobody was asked whether that one can go.
        false => OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(content)),
    };
    match written {
        Ok(()) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(format!(
            "{} is there already. Please choose another name.",
            path.display()
        )),
        Err(error) => Err(format!("Sepulkit can't write {}: {error}", path.display())),
    }
}

/// Until all of it is on the disk, the user keeps the file that was there before.
fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", Uuid::new_v4().simple()));
    let new = path.with_file_name(name);
    let written = File::create_new(&new).and_then(|mut file| {
        file.write_all(content)?;
        file.sync_all()
    });
    let done = written.and_then(|()| fs::rename(&new, path));
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done
}

/// Makes a copy for another program, in the folder of the app. It can't be changed, so a program that
/// changes images asks where to save them. Otherwise, the user's work would be gone with the copy.
pub fn lend(content: &[u8], name: &str, folder: &Path) -> io::Result<PathBuf> {
    take_back(folder, KEEP_LENT);
    let folder = folder.join(LENT).join(Uuid::new_v4().simple().to_string());
    fs::create_dir_all(&folder)?;
    let path = folder.join(name);
    fs::write(&path, content)?;
    set_read_only(&path, true)?;
    Ok(path)
}

/// Removes the copies that are older than a day.
pub fn tidy_up(folder: &Path) {
    take_back(folder, KEEP_LENT);
}

fn take_back(folder: &Path, age: Duration) {
    let Ok(entries) = fs::read_dir(folder.join(LENT)) else {
        return;
    };
    for entry in entries.flatten() {
        let changed = entry.metadata().and_then(|it| it.modified());
        let is_old = changed.is_ok_and(|changed| {
            let passed = SystemTime::now().duration_since(changed);
            passed.is_ok_and(|passed| passed >= age)
        });
        if !is_old {
            continue;
        }
        let files = fs::read_dir(entry.path()).into_iter().flatten().flatten();
        for file in files {
            // Windows doesn't remove files that can't be changed.
            let _ = set_read_only(&file.path(), false);
        }
        // If it doesn't work, a program still has it. It goes the next time.
        let _ = fs::remove_dir_all(entry.path());
    }
}

fn set_read_only(path: &Path, is_read_only: bool) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // Elsewhere than on Windows, everybody could write into it otherwise.
        permissions.set_mode(if is_read_only { 0o400 } else { 0o600 });
    }
    #[cfg(not(unix))]
    permissions.set_readonly(is_read_only);
    fs::set_permissions(path, permissions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_saved_where_the_user_wants_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let save = |content: &[u8], name: &str| save(content, Format::Gif, path(name));
        assert_eq!(save(b"one", "a.gif"), Ok(path("a.gif")));
        // The dialog has asked whether it can go.
        assert_eq!(save(b"two", "a.gif"), Ok(path("a.gif")));
        assert_eq!(fs::read(path("a.gif")).unwrap(), b"two");
        assert_eq!(save(b"three", "b"), Ok(path("b.gif")));
        // But nobody has asked about this one.
        let problem = save(b"four", "a").unwrap_err();
        assert!(problem.contains("is there already"), "{problem}");
        assert_eq!(fs::read(path("a.gif")).unwrap(), b"two");
        let problem = save(b"five", "nowhere/a.gif").unwrap_err();
        assert!(problem.starts_with("Sepulkit can't write"), "{problem}");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn copies_for_other_programs_are_gone_after_a_while() {
        let folder = tempfile::tempdir().unwrap();
        let copy = lend(b"one", "a.png", folder.path()).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), b"one");
        assert!(copy.ends_with("a.png"));
        assert!(fs::write(&copy, b"changed").is_err() || is_root());
        // The same name doesn't lead to the same file.
        assert_ne!(lend(b"two", "a.png", folder.path()).unwrap(), copy);
        tidy_up(folder.path());
        assert!(copy.exists());
        take_back(folder.path(), Duration::ZERO);
        assert_eq!(fs::read_dir(folder.path().join(LENT)).unwrap().count(), 0);
        // Nobody has opened anything yet.
        tidy_up(&folder.path().join("nowhere"));
    }

    /// Who can write everywhere.
    fn is_root() -> bool {
        cfg!(unix) && fs::read("/etc/shadow").is_ok()
    }
}
