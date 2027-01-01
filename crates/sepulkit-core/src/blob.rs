//! Images and other content that is too large for a message.

use std::{fmt, io};

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// The SHA-256 of the content, in lowercase hexadecimal.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlobId(pub String);

impl BlobId {
    /// As much of it as people and agents have to write. No two contents have the same start in practice.
    pub fn short(&self) -> &str {
        self.0.get(..12).unwrap_or(&self.0)
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Says how many bytes content has, without looking into it, or `None` if it isn't there. An agent asks
/// this about all content of its conversation before each request, so it has to be quick.
pub type SizeOf = dyn Fn(&BlobId) -> Option<u64> + Send + Sync;

/// Where such content is kept. All calls block, so don't make them on an async thread.
pub trait Blobs: Send + Sync {
    fn read(&self, id: &BlobId) -> io::Result<Bytes>;

    /// Whether it's there. If so, it stays for long enough to save it in a session. Call this before
    /// something refers to content that it hasn't written itself.
    fn keep(&self, id: &BlobId) -> bool {
        self.read(id).is_ok()
    }

    /// The content with an ID that starts like this. `None` if there's none, or more than one.
    fn find(&self, start: &str) -> Option<BlobId> {
        let _ = start;
        None
    }

    /// Returns once the content is safely on disk. Writing the same content again is cheap.
    fn write(&self, content: &[u8]) -> io::Result<BlobId>;
}
