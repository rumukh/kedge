//! Deletes images and other large content that no session has any more.
//!
//! Sessions share their content, and nobody counts who has what. So a session that's deleted leaves
//! its content behind, and [`Store::sweep`] looks for it later: it asks every session what it has,
//! and deletes the rest.
//!
//! It never deletes too much:
//!
//! - If one session can't be read, nobody knows what it needs. Then everything stays.
//! - Content is there before the session that has it is saved. So whatever was written or asked for
//!   lately stays, too.

use std::{
    collections::HashSet,
    fs::{self, File},
    io,
    path::PathBuf,
    sync::atomic::Ordering,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{Store, StoreError, disk::retry, file::SessionFile};

/// What a [sweep](Store::sweep) has done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// How many files are gone, and how large they were.
    pub files: u64,
    pub bytes: u64,
    /// So many more are there that no session has. They're too new, or something else uses them.
    pub left: u64,
}

impl Store {
    /// Whether there may be content that no session has. This is quick.
    pub fn needs_sweep(&self) -> bool {
        !self.all_needed().exists()
    }

    /// Deletes all content that no session has and that nobody has needed for this long. Looks into
    /// every session, so better do it when nothing else happens.
    pub fn sweep(&self, unused_for: Duration) -> Result<Swept, StoreError> {
        // Not when it comes to the content itself. By then, a session may have it that wasn't there
        // yet, and the computer may have slept for days.
        let start = SystemTime::now();
        let before = start.checked_sub(unused_for).unwrap_or(UNIX_EPOCH);
        let deleted = self.0.left_behind.load(Ordering::SeqCst);
        let swept = self.0.blobs.sweep(&self.needed()?, before)?;
        if swept.left == 0 {
            retry(|| File::create(self.all_needed()))?;
            if self.0.left_behind.load(Ordering::SeqCst) != deleted {
                // Meanwhile, somebody has deleted another session.
                self.look_again()?;
            }
        }
        Ok(swept)
    }

    /// Soon, there may be content that no session has. Somebody is about to delete or to replace a session, for
    /// example, or needs the content for something else. The next [sweep](Self::sweep) looks for it.
    pub fn leave_content_behind(&self) {
        self.0.left_behind.fetch_add(1, Ordering::SeqCst);
        if let Err(error) = self.look_again() {
            tracing::warn!(%error, "couldn't note that there's content to delete");
        }
    }

    fn look_again(&self) -> io::Result<()> {
        match retry(|| fs::remove_file(self.all_needed())) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Exists as long as every content has a session.
    fn all_needed(&self) -> PathBuf {
        self.folder().join("blobs").join("all-needed")
    }

    /// The hashes of everything that sessions and their branches have.
    fn needed(&self) -> Result<HashSet<String>, StoreError> {
        let mut folders = vec![self.folder().join("sessions")];
        let branches = self.folder().join("branches");
        if branches.exists() {
            for folder in fs::read_dir(branches)? {
                folders.push(folder?.path());
            }
        }
        let mut needed = HashSet::new();
        for folder in folders {
            let files = match fs::read_dir(&folder) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                files => files?,
            };
            for file in files {
                let path = file?.path();
                if path.extension().is_none_or(|kind| kind != "db") {
                    continue;
                }
                match SessionFile::open(&path, self.safety()) {
                    // It was never finished, so nobody knows that it exists.
                    Ok(None) => {}
                    Ok(Some(file)) => file.add_blobs(&mut needed)?,
                    // It was deleted just now.
                    Err(_) if !path.exists() => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(needed)
    }
}
