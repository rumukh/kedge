//! What an agent tool has to do.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    blob::Blobs,
    id::{ExecutionId, SessionId},
    message::Part,
};

/// How a tool is described to a model. It must not change during a session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// A JSON schema for the arguments.
    pub parameters: Value,
}

/// A tool keeps nothing in memory between calls, because the host can be replaced at any time.
/// What it needs to remember goes into [`ToolOutcome::state`].
#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;

    /// Says what a call would do. It may look at files, but must be quick and change nothing.
    ///
    /// An error means that the call can't run. The model gets it as the result.
    fn check(&self, arguments: &Value, place: &Workplace) -> Result<CallCheck, String>;

    /// Runs a call that was checked, saved and, if necessary, approved.
    async fn run(&self, arguments: Value, context: ToolContext) -> ToolOutcome;
}

/// Where a session works.
#[derive(Clone, Debug)]
pub struct Workplace {
    pub session: SessionId,
    /// The session's folder. Relative paths start here, unless the tool's state says otherwise.
    pub folder: PathBuf,
    /// Another one that only this session has, for files that nobody needs after it, such as the full
    /// output of a command. It may not exist yet.
    pub scratch: PathBuf,
    /// Whether the user trusts this folder. If not, everything but reading needs approval.
    pub trusted: bool,
    /// What time it is for whoever the agent works for, such as `Europe/Berlin`. They may be somewhere
    /// else than this computer. `None` if nobody knows it.
    pub time_zone: Option<String>,
    /// What this tool returned as [`ToolOutcome::state`] last time in this session.
    pub state: Option<Value>,
    /// Where the next command starts, if the shell has ever left `folder`. A model that writes a
    /// relative path may mean this one.
    pub shell_folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallCheck {
    /// One line for the user, such as `Edit src/main.rs`.
    pub title: String,
    /// The call changes nothing, so it may run together with other calls like it.
    pub read_only: bool,
    /// Why the user has to approve the call first. `None` if it can run right away.
    pub needs_approval: Option<String>,
    /// More about that for user interfaces that know this tool. Everyone else has the words above.
    pub details: Value,
}

pub struct ToolContext {
    pub execution: ExecutionId,
    /// What the user was asked before they approved this call, see [`CallCheck::needs_approval`].
    /// If the world can have changed since then, the tool has to make sure that it's still about
    /// the same.
    pub approved: Option<String>,
    pub place: Workplace,
    /// The same as [`Workplace::scratch`], but by now it exists.
    pub scratch: PathBuf,
    pub blobs: Arc<dyn Blobs>,
    /// When this fires, stop everything the call has started, then return what there is.
    pub cancel: CancellationToken,
    /// Shows output to the user while the call runs. It's neither saved nor sent to the model.
    pub live_output: Arc<dyn Fn(&str) + Send + Sync>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolOutcome {
    /// For the model.
    pub parts: Vec<Part>,
    pub is_error: bool,
    /// For the user interface, such as an exit code or a diff.
    pub details: Value,
    /// What the tool wants to remember for its next call in this session, such as the current
    /// folder of the shell. `None` leaves it as it was.
    pub state: Option<Value>,
}
