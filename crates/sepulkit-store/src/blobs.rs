//! Images and other large content, in files named after their hash.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

use bytes::Bytes;
use sepulkit_core::blob::{BlobId, Blobs};
use sha2::{Digest, Sha256};

use crate::{
    Swept,
    disk::{retry, sync_folder},
};

/// With fewer digits of a name, it's too easy to get something else by mistake.
const SHORTEST_START: usize = 8;

pub(crate) struct BlobFiles {
    folder: PathBuf,
    /// For the names of unfinished files.
    count: AtomicU64,
    /// Whoever has this can look how old a file is and delete it, and nobody renews it in between.
    age: Mutex<()>,
    /// See [`BlobFiles::size`].
    sizes: Mutex<HashMap<BlobId, u64>>,
}

impl BlobFiles {
    /// The caller is the only user of the folder.
    pub fn open(folder: &Path) -> io::Result<Self> {
        let files = Self {
            folder: folder.to_owned(),
            count: AtomicU64::new(0),
            age: Mutex::default(),
            sizes: Mutex::default(),
        };
        // Whatever a crash has left unfinished.
        let unfinished = files.unfinished();
        if unfinished.exists() {
            retry(|| fs::remove_dir_all(&unfinished))?;
        }
        fs::create_dir_all(&unfinished)?;
        Ok(files)
    }

    pub fn has(&self, id: &BlobId, size: u64) -> bool {
        let is_it = |path: &Path| fs::metadata(path).is_ok_and(|file| file.len() == size);
        self.path(id)
            .is_ok_and(|path| is_it(&path) && renew(&path, &self.age()))
    }

    /// How many bytes it has, or `None` if it isn't there. Agents ask for this before each request, and it
    /// never changes, so the disk is only asked once.
    pub fn size(&self, id: &BlobId) -> Option<u64> {
        let sizes = || self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(size) = sizes().get(id) {
            return Some(*size);
        }
        let size = fs::metadata(self.path(id).ok()?).ok()?.len();
        sizes().insert(id.clone(), size);
        Some(size)
    }

    fn age(&self) -> MutexGuard<'_, ()> {
        self.age.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Deletes everything but `needed`, and what somebody has written or renewed since `before`.
    pub fn sweep(&self, needed: &HashSet<String>, before: SystemTime) -> io::Result<Swept> {
        let mut swept = Swept::default();
        for folder in fs::read_dir(&self.folder)? {
            let folder = folder?;
            if !folder.file_type()?.is_dir() || folder.path() == self.unfinished() {
                continue;
            }
            for file in fs::read_dir(folder.path())? {
                let file = file?;
                let name = file.file_name();
                let is_unneeded = |name: &str| is_hash(name) && !needed.contains(name);
                if !name.to_str().is_some_and(is_unneeded) {
                    continue;
                }
                match self.delete_if_old(&file.path(), before) {
                    Ok(Some(size)) => {
                        swept.files += 1;
                        swept.bytes += size;
                    }
                    Ok(None) => swept.left += 1,
                    Err(error) => {
                        tracing::warn!(%error, "couldn't delete content that nobody needs");
                        swept.left += 1;
                    }
                }
            }
        }
        Ok(swept)
    }

    /// Returns the size if it's gone.
    fn delete_if_old(&self, path: &Path, before: SystemTime) -> io::Result<Option<u64>> {
        let _guard = self.age();
        let about = fs::metadata(path)?;
        if about.modified()? >= before {
            return Ok(None);
        }
        retry(|| fs::remove_file(path))?;
        Ok(Some(about.len()))
    }

    fn unfinished(&self) -> PathBuf {
        self.folder.join("unfinished")
    }

    fn path(&self, id: &BlobId) -> io::Result<PathBuf> {
        if !is_hash(&id.0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "that's no hash",
            ));
        }
        Ok(self.folder.join(&id.0[..2]).join(&id.0))
    }
}

impl Blobs for BlobFiles {
    fn read(&self, id: &BlobId) -> io::Result<Bytes> {
        let path = self.path(id)?;
        let content = retry(|| fs::read(&path))?;
        if hash(&content) != *id {
            let problem = format!("{} is damaged", path.display());
            return Err(io::Error::new(io::ErrorKind::InvalidData, problem));
        }
        Ok(content.into())
    }

    fn keep(&self, id: &BlobId) -> bool {
        self.path(id).is_ok_and(|path| renew(&path, &self.age()))
    }

    fn find(&self, start: &str) -> Option<BlobId> {
        if start.len() < SHORTEST_START || !is_hex(start) {
            return None;
        }
        let files = fs::read_dir(self.folder.join(&start[..2])).ok()?;
        let names = files.filter_map(|file| file.ok()?.file_name().into_string().ok());
        let mut fitting = names.filter(|name| is_hash(name) && name.starts_with(start));
        let found = fitting.next()?;
        fitting.next().is_none().then_some(BlobId(found))
    }

    fn write(&self, content: &[u8]) -> io::Result<BlobId> {
        let id = hash(content);
        let path = self.path(&id)?;
        let folder = path.parent().unwrap_or(&self.folder);
        // If it was damaged, this repairs it.
        let is_there = self.keep(&id) && self.read(&id).is_ok();
        if !is_there {
            if !folder.exists() {
                fs::create_dir_all(folder)?;
                sync_folder(&self.folder)?;
            }
            let number = self.count.fetch_add(1, Ordering::Relaxed);
            let unfinished = self.unfinished().join(number.to_string());
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&unfinished)?;
            file.write_all(content)?;
            file.sync_all()?;
            drop(file);
            // It gets its name only once it's complete.
            retry(|| fs::rename(&unfinished, &path))?;
        }
        sync_folder(folder)?;
        Ok(id)
    }
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && is_hex(name)
}

fn is_hex(text: &str) -> bool {
    let is_digit = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    text.bytes().all(is_digit)
}

/// Makes a file as young as a new one, so that a sweep leaves it alone. Returns whether it's there.
fn renew(path: &Path, _guard: &MutexGuard<'_, ()>) -> bool {
    let file = retry(|| OpenOptions::new().write(true).open(path));
    file.and_then(|file| file.set_modified(SystemTime::now()))
        .is_ok()
}

fn hash(content: &[u8]) -> BlobId {
    use std::fmt::Write;
    let mut id = String::with_capacity(64);
    for byte in Sha256::digest(content) {
        let _ = write!(id, "{byte:02x}");
    }
    BlobId(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_is_kept_once_and_checked_when_its_read() {
        let folder = tempfile::tempdir().unwrap();
        let blobs = BlobFiles::open(folder.path()).unwrap();
        let id = blobs.write(b"abc").unwrap();
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(id.0, expected);
        assert_eq!(blobs.write(b"abc").unwrap(), id);
        assert_eq!(&blobs.read(&id).unwrap()[..], b"abc");
        assert_eq!(fs::read_dir(blobs.unfinished()).unwrap().count(), 0);

        fs::write(blobs.path(&id).unwrap(), b"abd").unwrap();
        let error = blobs.read(&id).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        blobs.write(b"abc").unwrap();
        assert_eq!(&blobs.read(&id).unwrap()[..], b"abc");
        assert_eq!(blobs.size(&id), Some(3));
        let nonsense = BlobId("../../secret".into());
        assert_eq!(blobs.size(&nonsense), None);
        assert_eq!(blobs.size(&hash(b"never saved")), None);
        let error = blobs.read(&nonsense).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn the_start_of_a_name_is_enough_if_nothing_else_has_it() {
        let folder = tempfile::tempdir().unwrap();
        let blobs = BlobFiles::open(folder.path()).unwrap();
        let id = blobs.write(b"abc").unwrap();
        assert_eq!(blobs.find(id.short()), Some(id.clone()));
        assert_eq!(blobs.find(&id.0), Some(id.clone()));
        for nonsense in [
            "ba7816b",
            "ba7816bf0",
            "BA7816BF8F01",
            "..\\..\\secret",
            "ä7816bf8f01",
        ] {
            assert_eq!(blobs.find(nonsense), None, "{nonsense}");
        }
        let similar = format!("{}{}", id.short(), "0".repeat(52));
        fs::write(folder.path().join("ba").join(similar), "abd").unwrap();
        assert_eq!(blobs.find(id.short()), None);
        assert_eq!(blobs.find(&id.0), Some(id));
    }
}
