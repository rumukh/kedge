//! Sessions on disk.
//!
//! [`Store`] is the folder with everything in it, [`Session`] is an agent whose every step is
//! saved, and [`Reader`] shows what a session contains without running it.
//!
//! All calls block until the disk is done, so don't make them on an async thread. A session is
//! used by one owner at a time, but several can be used at once on different threads.
//!
//! ```text
//! <folder>/
//!   lock               held by the host that uses the folder
//!   index.db           the list of sessions, can be rebuilt from the session files
//!   said.db            a copy of what was said in all sessions, to find it. Can be made again
//!   sessions/<id>.db   one SQLite file per session
//!   branches/<id>/     more files like that, for the branches of an imported session
//!   blobs/ab/abcd…     images and other large content, named after its hash
//!   scratch/<id>/      files that tools leave for the session
//!   extensions.db      all versions of all extensions, and their states
//!   unfinished/        files that don't count yet
//! ```

mod blobs;
mod disk;
pub mod extensions;
mod file;
mod import;
mod index;
mod reader;
mod row;
pub mod said;
mod session;
mod store;
mod sweep;

use std::{collections::BTreeMap, path::PathBuf};

use sepulkit_core::{
    agent::{Changed, ModelChoice, Status},
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::Cost,
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use self::{
    disk::{Care, Obstacle, look_for_obstacle, remove_folder},
    import::{Branch, Import, Origin, Recording, Since},
    reader::Reader,
    session::Session,
    store::Store,
    sweep::Swept,
};

#[derive(Clone, Debug)]
pub struct NewSession {
    pub id: SessionId,
    pub title: String,
    pub folder: PathBuf,
    pub model: ModelChoice,
}

/// What a list of sessions shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub title: String,
    pub folder: PathBuf,
    pub created: Timestamp,
    /// When something has last happened in it.
    pub changed: Timestamp,
    pub status: Status,
    /// The rights with which somebody has sent something that isn't over, see
    /// [`Agent::grants`](sepulkit_core::agent::Agent::grants). A prompt may wait for a long time, also
    /// if nothing is running.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<GrantId>,
    /// The host's own values, such as whether the user has read the last reply.
    #[serde(default)]
    pub extra: BTreeMap<String, Value>,
}

/// What a session has cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spent {
    pub all: Cost,
    /// The part of it that only [kept](sepulkit_core::agent::Record::Refreshed) the conversation in the
    /// server's cache, while nobody asked anything.
    pub kept: Option<Cost>,
}

/// What the host has said about changes in several turns, see [`Reader::all_changed`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AllChanged {
    /// The oldest first. Each of them counts on its own, so what another one has
    /// [replaced](sepulkit_core::agent::Changed::from) isn't in here.
    pub known: Vec<Changed>,
    /// In so many turns, there were calls, and nobody has said anything about what they have changed.
    pub unknown: u64,
}

/// A call that has ended, without what it has returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallHead {
    pub id: ExecutionId,
    /// The turn that it was made in.
    pub turn: Option<PromptId>,
    /// The [title](sepulkit_core::agent::Call::title) of the call. If its tool has never checked it,
    /// this is the name of the tool.
    pub title: String,
    pub ended: Timestamp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    /// Mostly empty if the session is damaged and nobody has seen it before.
    pub info: SessionInfo,
    /// Why the session can't be opened. Its file is still there.
    pub damaged: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("There's no such session.")]
    NotFound,
    #[error("A session with this ID already exists.")]
    AlreadyExists,
    #[error("This session is already open.")]
    AlreadyOpen,
    /// The session is set aside. Its file is unchanged.
    #[error("The file of this session is damaged: {0}")]
    Damaged(String),
    #[error("Another Sepulkit host is using this folder.")]
    InUse,
    /// The disk is full, a file is locked or the like. It may work later.
    #[error("The disk didn't do what it should: {0}")]
    Disk(String),
}
