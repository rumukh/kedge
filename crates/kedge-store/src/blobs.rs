//! Images and other large content, in files named after their hash.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use bytes::Bytes;
use kedge_core::blob::{BlobId, Blobs};
use sha2::{Digest, Sha256};

use crate::disk::{retry, sync_folder};

pub(crate) struct BlobFiles {
    folder: PathBuf,
    /// For the names of unfinished files.
    count: AtomicU64,
}

impl BlobFiles {
    /// The caller is the only user of the folder.
    pub fn open(folder: &Path) -> io::Result<Self> {
        let files = Self {
            folder: folder.to_owned(),
            count: AtomicU64::new(0),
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
        let metadata = self.path(id).and_then(fs::metadata);
        metadata.is_ok_and(|file| file.len() == size)
    }

    fn unfinished(&self) -> PathBuf {
        self.folder.join("unfinished")
    }

    fn path(&self, id: &BlobId) -> io::Result<PathBuf> {
        let is_hash = id.0.len() == 64
            && id
                .0
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if !is_hash {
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

    fn write(&self, content: &[u8]) -> io::Result<BlobId> {
        let id = hash(content);
        let path = self.path(&id)?;
        let folder = path.parent().unwrap_or(&self.folder);
        // If it was damaged, this repairs it.
        let is_there = self.read(&id).is_ok();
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
        let nonsense = BlobId("../../secret".into());
        let error = blobs.read(&nonsense).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
