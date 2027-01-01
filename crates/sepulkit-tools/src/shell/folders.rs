//! A folder of its own for each command that wants one, such as a browser with its profile.
//!
//! A server hears where it may make it, see [`SERVER_MARK`](crate::SERVER_MARK). All others only hear of the file
//! for [images](crate::IMAGES_MARK). It goes with the command, however that ends. If the host ends first, the next one
//! removes what's left.

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use sepulkit_core::{blob::Blobs, id::ExecutionId, message::Part};

use crate::image;

/// As long as this file is in there, a server isn't ready yet. The same in `sepulkit-cli`.
pub const STARTING: &str = "starting";

/// Every browser locks this file, because the user can also start one, and that isn't known here. The same in
/// `sepulkit-cli`.
const LOCK: &str = "lock";

/// What a command had open may still be closing. Its result waits for that, but not for long.
const PATIENCE: Duration = Duration::from_secs(2);

/// On a busy computer, that can take much longer. Then it goes on without anybody waiting for it.
const LONGEST: Duration = Duration::from_secs(60 * 60);

const LONGEST_PAUSE: Duration = Duration::from_secs(5);

/// How many of them take longer.
static LATE: Mutex<usize> = Mutex::new(0);
static LATE_HAS_CHANGED: Condvar = Condvar::new();

/// A command can show so many images. All of them stay in the conversation.
const MOST_IMAGES: usize = 4;

/// In bytes.
const LARGEST_IMAGE: u64 = 50 << 20;

/// On Windows, a path can't be long. So its name is only the end of the ID, and that's a random number.
pub fn of(all: &Path, call: ExecutionId) -> PathBuf {
    let id = call.to_string();
    all.join(id.rsplit('-').next().unwrap_or(&id))
}

/// Where a command can write down which images the agent should see.
pub fn list_of_images(folder: &Path) -> PathBuf {
    folder.join("images")
}

/// What the agent gets because of that. If something is wrong with an image, its path is all there is.
pub fn images(folder: &Path, blobs: &dyn Blobs) -> Vec<Part> {
    let list = fs::read_to_string(list_of_images(folder)).unwrap_or_default();
    // Windows PowerShell can't write without one.
    let list = list.trim_start_matches('\u{feff}');
    let show = |path: &str| {
        let size = fs::metadata(path).ok()?.len();
        let bytes = (size <= LARGEST_IMAGE).then(|| fs::read(path).ok())??;
        let format = image::format(&bytes)?;
        let picture = image::prepare(bytes, format).ok()?;
        Some(Part::Image {
            blob: blobs.write(&picture.bytes).ok()?,
            media_type: picture.media_type.into(),
        })
    };
    let mut parts: Vec<Part> = list.lines().take(MOST_IMAGES).filter_map(show).collect();
    if list.lines().count() > MOST_IMAGES {
        let text =
            format!("Only the first {MOST_IMAGES} images are here. `read` shows the others.");
        parts.push(Part::Text(text));
    }
    parts
}

/// Blocks for a moment. If it isn't there, that's fine. If something holds on to it for longer than an hour, it stays until
/// the next host starts.
pub fn remove(folder: &Path) {
    #[cfg(unix)]
    if folder.join(LOCK).exists() {
        sepulkit_contain::end_users_of(folder);
    }
    if !is_gone_within(folder, PATIENCE) {
        // The user may be signed in in there, so it doesn't just stay.
        let folder = folder.to_owned();
        let count = |change: fn(&mut usize)| {
            change(&mut LATE.lock().unwrap_or_else(PoisonError::into_inner));
            LATE_HAS_CHANGED.notify_all();
        };
        count(|late| *late += 1);
        let go_on = move || {
            is_gone_within(&folder, LONGEST);
            count(|late| *late -= 1);
        };
        if thread::Builder::new()
            .name("folder".into())
            .spawn(go_on)
            .is_err()
        {
            count(|late| *late -= 1);
        }
    }
}

/// Blocks until none of them takes longer any more. They end with this process, so it can do that before.
pub fn wait_for_late(longest: Duration) {
    let late = LATE.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = LATE_HAS_CHANGED.wait_timeout_while(late, longest, |late| *late > 0);
}

fn is_gone_within(folder: &Path, patience: Duration) -> bool {
    let start = Instant::now();
    let mut pause = Duration::from_millis(20);
    loop {
        // What it says can also be about something in there.
        let is_gone = fs::remove_dir_all(folder).is_ok()
            || fs::symlink_metadata(folder)
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        if is_gone || start.elapsed() > patience {
            return is_gone;
        }
        thread::sleep(pause);
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// What nobody uses any more. `known` are the folders of all commands that are running.
pub fn left_in(all: &Path, known: &[PathBuf]) -> Vec<PathBuf> {
    let entries = fs::read_dir(all).into_iter().flatten().flatten();
    let folders = entries.map(|entry| entry.path());
    folders
        .filter(|folder| !known.contains(folder) && !is_held(&folder.join(LOCK)))
        .collect()
}

fn is_held(lock: &Path) -> bool {
    let lock = File::open(lock);
    lock.is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(TryLockError::WouldBlock)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_nobody_uses_is_left() {
        let all = tempfile::tempdir().unwrap();
        let all = all.path();
        assert!(left_in(&all.join("missing"), &[]).is_empty());
        let make = |name: &str| {
            let folder = all.join(name);
            fs::create_dir_all(folder.join("files")).unwrap();
            fs::write(folder.join(LOCK), "").unwrap();
            folder
        };
        let [known, held, left] = ["known", "held", "left"].map(make);
        let lock = File::open(held.join(LOCK)).unwrap();
        lock.lock().unwrap();
        let known = [known];
        assert!(left_in(all, &known) == [&*left]);
        remove(&left);
        remove(&left);
        assert!(!left.exists());
        drop(lock);
        // On Unix, another test that's just starting a program has all of our files for a moment, also with their locks.
        let start = Instant::now();
        while left_in(all, &known).is_empty() && start.elapsed() < PATIENCE {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(left_in(all, &known) == [held]);
    }

    /// The files of a browser can stay open for a while after it has ended.
    #[test]
    fn what_something_holds_on_to_goes_later() {
        let all = tempfile::tempdir().unwrap();
        let folder = all.path().join("browser");
        let files = folder.join("files");
        fs::create_dir_all(&files).unwrap();
        let file = files.join("cookies");
        fs::write(&file, "").unwrap();
        #[cfg(windows)]
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            File::options()
                .read(true)
                .share_mode(0)
                .open(&file)
                .unwrap()
        };
        #[cfg(unix)]
        let allow = |mode| {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&files, fs::Permissions::from_mode(mode)).unwrap();
        };
        #[cfg(unix)]
        allow(0o500);
        remove(&folder);
        // Root can delete everything.
        if file.exists() {
            #[cfg(windows)]
            drop(held);
            #[cfg(unix)]
            allow(0o700);
        }
        wait_for_late(3 * LONGEST_PAUSE);
        assert!(!folder.exists(), "it stays");
    }
}
