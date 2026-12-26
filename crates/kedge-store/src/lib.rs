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
//!   sessions/<id>.db   one SQLite file per session
//!   blobs/ab/abcd…     images and other large content, named after its hash
//!   scratch/<id>/      files that tools leave for the session
//! ```

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use kedge_core::{
    agent::{Agent, CallEnded, Input, ModelChoice, Output, Setup, Status, Turn, TurnHead},
    blob::Blobs,
    id::{ExecutionId, PromptId, SessionId},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A folder with sessions. Only one can be open for a folder at a time, on the whole machine.
///
/// Cheap to clone.
#[derive(Clone)]
pub struct Store {
    _todo: (),
}

impl Store {
    /// Opens the folder, and creates it if it's new.
    ///
    /// After a handover, the previous host may need a moment to let go of it. This waits up to
    /// `patience` for that, then fails with [`StoreError::InUse`].
    pub fn open(folder: &Path, patience: Duration) -> Result<Store, StoreError> {
        let _ = (folder, patience);
        todo!()
    }

    /// Creates a session, [on hold](Input::Hold). The client may choose the ID, and can't use
    /// one twice.
    pub fn create(
        &self,
        new: NewSession,
        setup: Setup,
        now: Timestamp,
    ) -> Result<Session, StoreError> {
        let _ = (new, setup, now);
        todo!()
    }

    /// Opens a session to go on with it, [on hold](Input::Hold). Fast even for huge sessions,
    /// because it only reads what the model still gets.
    ///
    /// The output says which calls were lost when the last host died. Send
    /// [`Input::Release`] to let the agent go on.
    ///
    /// If the file is damaged, the session is set aside, and all others still work.
    pub fn session(
        &self,
        id: SessionId,
        setup: Setup,
        now: Timestamp,
    ) -> Result<(Session, Output), StoreError> {
        let _ = (id, setup, now);
        todo!()
    }

    /// Opens a session only to show it. This also works while it's running.
    pub fn read(&self, id: SessionId) -> Result<Reader, StoreError> {
        let _ = id;
        todo!()
    }

    /// All sessions, the one that changed last first.
    pub fn list(&self) -> Result<Vec<Listed>, StoreError> {
        todo!()
    }

    /// The sessions that may have something left to do, without opening all of them. The host has
    /// to open these when it starts. It may name too many, but never too few.
    pub fn unfinished(&self) -> Result<Vec<SessionId>, StoreError> {
        todo!()
    }

    /// Deletes a session and its files. It must not be open.
    pub fn delete(&self, id: SessionId) -> Result<(), StoreError> {
        let _ = id;
        todo!()
    }

    pub fn blobs(&self) -> Arc<dyn Blobs> {
        todo!()
    }

    /// The folder for [`ToolContext::scratch`](kedge_core::tool::ToolContext::scratch). Creates
    /// it if necessary.
    pub fn scratch(&self, id: SessionId) -> Result<PathBuf, StoreError> {
        let _ = id;
        todo!()
    }
}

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
    /// When something was last saved.
    pub changed: Timestamp,
    pub status: Status,
    /// The host's own values, such as whether the user has read the last reply.
    #[serde(default)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub info: SessionInfo,
    /// Why the session can't be opened. Its file is still there.
    pub damaged: Option<String>,
}

/// An agent whose every step is saved.
pub struct Session {
    _todo: (),
}

impl Session {
    /// Passes the input to the agent, saves what follows from it, and only then returns what to
    /// do and to show.
    ///
    /// If saving fails, for example because the disk is full, the input isn't lost: call
    /// [`Session::save_again`] later. Until then, tell the sender that it didn't work.
    pub fn handle(&mut self, now: Timestamp, input: Input) -> Result<Output, StoreError> {
        let _ = (now, input);
        todo!()
    }

    /// Tries again to save what couldn't be saved, and returns everything that was held back.
    /// Its answer is always `Ok`.
    pub fn save_again(&mut self) -> Result<Output, StoreError> {
        todo!()
    }

    pub fn agent(&self) -> &Agent {
        todo!()
    }

    /// Counts from the next request on.
    pub fn set_setup(&mut self, setup: Setup) {
        let _ = setup;
        todo!()
    }

    pub fn info(&self) -> &SessionInfo {
        todo!()
    }

    pub fn set_title(&mut self, title: String) -> Result<(), StoreError> {
        let _ = title;
        todo!()
    }

    /// Changes one of the [host's own values](SessionInfo::extra). `None` removes it.
    pub fn set_extra(&mut self, key: &str, value: Option<Value>) -> Result<(), StoreError> {
        let _ = (key, value);
        todo!()
    }

    /// The running turn, including the reply that's still being written. Large outputs are left
    /// out, see [`Reader::turn`].
    pub fn running_turn(&self) -> Result<Option<Turn>, StoreError> {
        todo!()
    }
}

/// Shows what a session contains.
pub struct Reader {
    _todo: (),
}

impl Reader {
    /// Turns without their content, oldest first: the newest ones, or the newest ones before
    /// another turn.
    pub fn heads(
        &self,
        before: Option<PromptId>,
        newest: usize,
    ) -> Result<Vec<TurnHead>, StoreError> {
        let _ = (before, newest);
        todo!()
    }

    /// One turn. So that it's quick even with hundreds of calls, outputs of more than
    /// [`LARGEST_SHOWN`](kedge_core::agent::LARGEST_SHOWN) bytes are left out. [`Reader::call`]
    /// gets them.
    pub fn turn(&self, id: PromptId) -> Result<Option<Turn>, StoreError> {
        let _ = id;
        todo!()
    }

    /// Everything a call has returned.
    pub fn call(&self, id: ExecutionId) -> Result<Option<CallEnded>, StoreError> {
        let _ = id;
        todo!()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("There's no such session.")]
    NotFound,
    #[error("A session with this ID already exists.")]
    AlreadyExists,
    /// The session is set aside. Its file is unchanged.
    #[error("The file of this session is damaged: {0}")]
    Damaged(String),
    #[error("Another Kedge host is using this folder.")]
    InUse,
    /// The disk is full, a file is locked or the like. It may work later.
    #[error("The disk didn't do what it should: {0}")]
    Disk(String),
}
