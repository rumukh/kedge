//! A turn as clients see it.

use std::{fmt, time::Duration};

use serde_json::Value;

use super::record::{CallEnd, Entry, StretchReason, TurnEnd};
use crate::{
    id::{ExecutionId, PromptId, RequestId},
    message::{Part, Usage, UserMessage},
    time::Timestamp,
};

/// One prompt and everything the agent did because of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub head: TurnHead,
    pub items: Vec<Item>,
}

/// A turn without its content. Enough for a list of prompts and how they ended.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnHead {
    /// The prompt that started it. Every prompt starts at most one turn.
    pub id: PromptId,
    pub message: UserMessage,
    /// The model that was chosen when the turn started.
    pub model: String,
    pub effort: Option<String>,
    pub started: Timestamp,
    /// `None` while it's running.
    pub ended: Option<Ended>,
    /// Of all requests together.
    pub usage: Usage,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub end: TurnEnd,
    pub took: Duration,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text {
        id: PartId,
        text: String,
    },
    Thinking {
        id: PartId,
        text: String,
        started: Option<Timestamp>,
        took: Option<Duration>,
    },
    Call(Call),
    /// Something Kedge told the model.
    Note(UserMessage),
    /// The model no longer gets everything that came before.
    FreshStretch {
        why: StretchReason,
        /// How many old tool outputs and images were cleared.
        cleared: u32,
        summarised: bool,
    },
}

/// Names a piece of text or thinking. Unique within a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PartId {
    pub request: RequestId,
    pub index: u32,
}

impl fmt::Display for PartId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.request, self.index)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: ExecutionId,
    pub tool: String,
    /// JSON as the model wrote it. It may be broken.
    pub arguments: String,
    /// One line for the user, such as `Edit src/main.rs`. `None` until the tool has checked the
    /// call.
    pub title: Option<String>,
    pub state: CallState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallState {
    /// The model is still writing the arguments.
    Writing,
    /// Waits for the calls before it, or for the tool to check it.
    Planned,
    /// Waits for the user, see [`Input::Decide`](super::Input::Decide).
    NeedsApproval {
        reason: String,
    },
    /// The user has approved it. It starts when the calls before it have ended.
    Approved,
    Running {
        since: Timestamp,
        approved: bool,
    },
    Ended(CallResult),
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallResult {
    pub end: CallEnd,
    pub is_error: bool,
    /// What the model got.
    pub parts: Vec<Part>,
    /// For the user interface, such as an exit code or a diff.
    pub details: Value,
    /// `None` if it never ran.
    pub took: Option<Duration>,
    pub approved: bool,
    /// If `parts` and `details` were left out to save time, their size in bytes.
    pub left_out: Option<u64>,
}

impl Turn {
    /// Puts a turn together from its records.
    ///
    /// Takes everything from [`TurnStarted`](super::Record::TurnStarted) on. Records that
    /// belong to another turn or to none are skipped. `None` if there's no such turn in there.
    pub fn from_entries(id: PromptId, entries: impl IntoIterator<Item = Entry>) -> Option<Turn> {
        let _ = (id, entries.into_iter());
        todo!()
    }
}
