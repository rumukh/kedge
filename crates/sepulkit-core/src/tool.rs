//! What an agent tool has to do.

use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    blob::Blobs,
    id::{ExecutionId, PromptId, RequestId, SessionId},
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

    /// The same where commands are locked in, if calls can want something else there.
    fn spec_in_lock(&self) -> Option<&ToolSpec> {
        None
    }

    /// How earlier versions have described it, as far as all of that still holds. A session that has started with one
    /// of these keeps it. With another description, it would have to start a fresh stretch. A test in `sepulkit-host`
    /// knows what each release has said, and fails if something of it is missing here.
    fn earlier(&self) -> &[ToolSpec] {
        &[]
    }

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
    /// The request that the model has answered with this call. It writes all calls of one reply at once, so it
    /// didn't know yet how those before this one would end.
    pub request: RequestId,
    /// The session's folder. Relative paths start here, unless the tool's state says otherwise.
    pub folder: PathBuf,
    /// Another one that only this session has, for files that nobody needs after it, such as the full
    /// output of a command. It may not exist yet.
    pub scratch: PathBuf,
    /// Whether the user trusts this folder. If not, everything but reading needs approval or is locked in.
    pub trusted: bool,
    /// Whether everything is allowed in this session. Then nobody looks at a question.
    pub allows_all: bool,
    /// Whether commands are locked in here, if the system can do that.
    pub locks: bool,
    /// Whether this is a worktree of a repository that the user trusts, although they don't trust this folder. Then its
    /// `.git` is none of its business.
    pub is_from_trusted: bool,
    /// Whether commands may use the internet that are locked in. From then on, they could send away whatever gets
    /// into this session.
    pub internet: bool,
    /// What time it is for whoever the agent works for, such as `Europe/Berlin`. They may be somewhere
    /// else than this computer. `None` if nobody knows it.
    pub time_zone: Option<String>,
    /// Whose work the agent does, see [`Prompt::work`](crate::agent::Prompt::work). If it gives some of
    /// it to another agent, that one does the same work.
    pub work: Option<PromptId>,
    /// The folder because of which they do. It can be one above it.
    pub trusted_folder: Option<PathBuf>,
    /// What this tool returned as [`ToolOutcome::state`] last time in this session.
    pub state: Option<Value>,
    /// Where the next command starts, if the shell has ever left `folder`. A model that writes a
    /// relative path may mean this one.
    pub shell_folder: Option<PathBuf>,
    /// Where commands have their temporary files. That isn't always where a model believes it to be.
    pub temporary: PathBuf,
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
    /// When this fires, nobody can wait for the call any longer. If it can, it returns what there is by
    /// now, and the rest goes on [in the background](ToolOutcome::background). All others ignore this.
    pub detach: CancellationToken,
    /// Shows output to the user while the call runs. It's neither saved nor sent to the model.
    pub live_output: Arc<dyn Fn(&str) + Send + Sync>,
    pub instructions: Arc<FindInstructions>,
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
    /// Something that this call has started goes on without it. Its end comes later, as
    /// [`Input::BackgroundEnded`](crate::agent::Input::BackgroundEnded).
    pub background: Option<Background>,
    /// What the user wants to be followed where this call was at work, for example in a subfolder. The
    /// agent hears of it unless it knows it by now, see [`CallEnded::instructions`].
    ///
    /// [`CallEnded::instructions`]: crate::agent::CallEnded::instructions
    pub instructions: Vec<Instructions>,
}

/// A file with instructions that isn't in the system prompt, such as the `AGENTS.md` of a subfolder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instructions {
    pub file: String,
    /// Whether the agent should hear of it. If not, it knows what's in it, for example because the call was
    /// about this very file, or it doesn't count. Then this only saves looking at it again.
    pub is_news: bool,
    /// Whether it's as good as the user's own words. If not, a stranger can have written it.
    pub is_users: bool,
}

/// Finds the [instructions](ToolOutcome::instructions) that count for these files and folders. If one of
/// them isn't there any more, it's about the folder that it was in. This looks at the disk, so it blocks.
pub type FindInstructions = dyn Fn(&[PathBuf]) -> Vec<Instructions> + Send + Sync;

/// What goes on in the background after its call has returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    /// It stays until somebody stops it. If it ends all the same, the agent hears that together with its
    /// next request.
    Server,
    /// It comes to an end, and the agent waits for that. So its end wakes the agent.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Task,
}
