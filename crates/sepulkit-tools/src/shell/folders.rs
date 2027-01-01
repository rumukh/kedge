//! A folder of its own for each command that wants one, such as a browser with its profile.
//!
//! A server hears where it may make it, see [`SERVER_MARK`](crate::SERVER_MARK). All others only hear of the file
//! for [images](crate::IMAGES_MARK). It goes with the command, however that ends. If the host ends first, the next one
//! removes what's left.

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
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

/// What a command had open may still be closing.
const PATIENCE: Duration = Duration::from_secs(10);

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

/// Blocks. If it isn't there, that's fine. If something holds on to it for too long, it stays until the next
/// host starts.
pub fn remove(folder: &Path) {
    #[cfg(unix)]
    if folder.join(LOCK).exists() {
        sepulkit_contain::end_users_of(folder);
    }
    let start = Instant::now();
    while let Err(error) = fs::remove_dir_all(folder)
        && error.kind() != io::ErrorKind::NotFound
        && start.elapsed() < PATIENCE
    {
        thread::sleep(Duration::from_millis(50));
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
}
