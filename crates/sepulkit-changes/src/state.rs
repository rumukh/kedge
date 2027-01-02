//! What a file is at some moment.

use std::sync::Arc;

use sepulkit_core::time::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Of larger files, only the hash is known. Nobody reads what's different in them.
pub const LARGEST_TEXT: usize = 1 << 20;

/// The SHA-256 of a file's bytes, as the tools that edit files write it down.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Hash(pub Arc<str>);

impl Hash {
    pub fn of(bytes: &[u8]) -> Self {
        let hash = Sha256::digest(bytes);
        let hex: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
        Self(hex.into())
    }
}

/// `None` if it isn't there.
pub type State = Option<File>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct File {
    /// `None` if nobody has read it, because it's too large or there are too many.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<Hash>,
    /// This is how Git keeps it. With `\r\n` at the ends of its lines, it has this hash, and that's how Git writes
    /// most files on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_windows: Option<Hash>,
    /// Its size, and when it was written. That has to do for a file that nobody has read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<(u64, Timestamp)>,
    /// Somebody has read it on the disk right before an edit, and the last commit when the turn began has the same.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_commit: bool,
    /// It's a link. What's in it is where it leads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_link: bool,
    /// What's in it, if it's text and not too large.
    #[serde(skip)]
    pub text: Option<Arc<str>>,
}

impl File {
    /// As it is on the disk.
    pub fn on_disk(bytes: &[u8]) -> Self {
        Self {
            hash: Some(Hash::of(bytes)),
            text: text(bytes),
            ..Self::default()
        }
    }

    /// As it is in a commit.
    pub fn in_git(bytes: &[u8]) -> Self {
        let text = text(bytes).filter(|_| !is_address(bytes));
        let on_windows = match &text {
            Some(text) if !text.contains('\r') => Hash::of(text.replace('\n', "\r\n").as_bytes()),
            _ => Hash::of(bytes),
        };
        Self {
            hash: Some(Hash::of(bytes)),
            on_windows: Some(on_windows),
            text,
            ..Self::default()
        }
    }

    /// All that it can have.
    pub fn hashes(&self) -> impl Iterator<Item = &Hash> {
        self.hash.iter().chain(&self.on_windows)
    }

    /// Only this is known about it.
    pub fn with_hash(hash: Hash) -> Self {
        Self {
            hash: Some(hash),
            ..Self::default()
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        match (&self.hash, &other.hash) {
            (Some(one), Some(two)) => match (&self.on_windows, &other.on_windows) {
                (Some(as_written), None) => one == two || as_written == two,
                (None, Some(as_written)) => one == two || as_written == one,
                _ => one == two,
            },
            (None, None) => self.stamp.is_some() && self.stamp == other.stamp,
            _ => false,
        }
    }
}

/// Git only has the address of a large file that's kept somewhere else.
pub fn is_address(bytes: &[u8]) -> bool {
    bytes.starts_with(b"version https://git-lfs.github.com/spec/")
}

/// Git's own form of a text is the same as the one that it writes to the disk.
pub fn is_same(one: &State, other: &State) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => one.is_same(other),
        (None, None) => true,
        _ => false,
    }
}

fn text(bytes: &[u8]) -> Option<Arc<str>> {
    let text = str::from_utf8(bytes).ok()?;
    (bytes.len() <= LARGEST_TEXT && !text.contains('\0')).then(|| text.into())
}
