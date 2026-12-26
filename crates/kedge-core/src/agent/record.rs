//! What gets saved.

use std::{collections::BTreeMap, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    input::{ModelChoice, Prompt},
    state::Carried,
};
use crate::{
    id::{ExecutionId, PromptId, RequestId},
    message::{AssistantMessage, Message, Part, Usage, UserMessage},
    model::{ModelError, ModelErrorKind},
    time::Timestamp,
    tool::ToolSpec,
};

/// One line of a session's log.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub at: Timestamp,
    pub record: Record,
}

/// Something that has happened in a session.
///
/// The state of an agent follows from its records alone, so they're all it needs after a
/// restart.
///
/// **These types are stored, so they may only grow.** Add optional fields and new variants, but
/// don't rename or remove anything, and don't give anything a new meaning. An older version
/// skips the records it doesn't know. A new kind of record must therefore never change what the
/// model gets, what's waiting or what's running. Use one of the existing kinds for that.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Record {
    ModelChosen(ModelChoice),

    /// A new prompt, or new content for a waiting one.
    PromptAccepted(Prompt),
    PromptRemoved {
        id: PromptId,
    },
    /// All waiting prompts in their new order.
    PromptsOrdered {
        order: Vec<PromptId>,
    },

    /// A waiting prompt went to the model. The message is repeated here, so that a turn can be
    /// shown without looking for the prompt.
    TurnStarted {
        turn: PromptId,
        message: UserMessage,
        model: String,
        effort: Option<String>,
    },
    TurnResumed {
        turn: PromptId,
    },
    /// The user wants the turn to end. Saved at once, so that a restart doesn't bring it back.
    StopWanted {
        turn: PromptId,
    },
    TurnEnded {
        turn: PromptId,
        end: TurnEnd,
    },

    /// Kedge told the model something.
    Noted {
        /// If it came as a [note](super::Delivery::Note).
        prompt: Option<PromptId>,
        message: UserMessage,
        why: NoteReason,
    },
    /// From here on the model gets this stretch and what follows, but nothing older.
    StretchStarted(Box<Stretch>),

    /// A complete reply.
    Replied {
        request: RequestId,
        reply: AssistantMessage,
        /// One for each tool call, in the same order.
        calls: Vec<ExecutionId>,
        /// How long the model thought, by the number of the thinking part among the items shown.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        thinking: BTreeMap<u32, Thought>,
    },
    /// What the model had said when the user stopped it.
    CutShort {
        request: RequestId,
        text: AssistantMessage,
    },
    RequestFailed {
        failure: Failure,
        /// When the request is sent again. `None` if something else has to happen first.
        retry_at: Option<Timestamp>,
    },

    ApprovalWanted {
        call: ExecutionId,
        title: String,
        read_only: bool,
        reason: String,
    },
    Approved {
        call: ExecutionId,
    },
    /// Saved before the call runs. From here on it's never run again.
    CallStarted {
        call: ExecutionId,
        title: String,
        read_only: bool,
    },
    CallEnded(CallEnded),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallEnded {
    pub call: ExecutionId,
    pub end: CallEnd,
    pub is_error: bool,
    /// For the model.
    pub parts: Vec<Part>,
    /// For the user interface.
    #[serde(default)]
    pub details: Value,
    /// What the tool wants to remember.
    pub state: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallEnd {
    /// The tool came to its end, with or without an error.
    Finished,
    /// It was cancelled while it ran. Its output may be incomplete.
    Cancelled,
    /// Kedge died while it ran, or it didn't react when it was cancelled. Nobody knows what it
    /// has done.
    Unknown,
    /// The user didn't allow it. It never ran.
    Denied,
    /// It couldn't run, for example because its arguments were broken, or it was too late.
    NotRun,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The agent has finished.
    Completed,
    /// The user has steered the agent. The next turn takes over.
    Steered,
    /// The user stopped it.
    Stopped,
    /// The model declined to go on.
    Refused,
    /// Something went wrong. [`Input::Resume`](super::Input::Resume) goes on from here.
    Failed(Failure),
}

/// Something that went wrong, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    SignInNeeded,
    RateLimited,
    Unavailable,
    Connection,
    InputTooLong,
    Rejected,
    Protocol,
    /// The replies kept hitting the output limit.
    OutputLimit,
    /// The agent kept making the same failing call.
    Repeating,
}

impl From<ModelErrorKind> for FailureKind {
    fn from(kind: ModelErrorKind) -> Self {
        match kind {
            ModelErrorKind::SignInNeeded => Self::SignInNeeded,
            ModelErrorKind::RateLimited => Self::RateLimited,
            ModelErrorKind::Unavailable => Self::Unavailable,
            ModelErrorKind::Connection => Self::Connection,
            ModelErrorKind::InputTooLong => Self::InputTooLong,
            ModelErrorKind::Rejected => Self::Rejected,
            ModelErrorKind::Protocol => Self::Protocol,
        }
    }
}

impl From<ModelError> for Failure {
    fn from(error: ModelError) -> Self {
        Self {
            kind: error.kind.into(),
            message: error.message,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteReason {
    /// It came as a [note](super::Delivery::Note).
    Prompt,
    /// The agent repeats itself.
    Repeating,
    /// The output limit cut off a reply without tool calls.
    CutOff,
}

/// Everything a model gets until the next stretch starts, except what follows this record.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stretch {
    pub why: StretchReason,
    pub system: Arc<str>,
    pub tools: Arc<[ToolSpec]>,
    pub history: Vec<Arc<Message>>,
    /// How many old tool outputs and images were cleared.
    pub cleared: u32,
    /// What the summary has used, if there is one.
    pub summary: Option<Usage>,
    /// The rest of the state, so that nothing before this record has to be read again.
    pub carried: Carried,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StretchReason {
    /// The first request of the session.
    First,
    /// The context was full.
    Full,
    /// Kedge has other tools now.
    NewTools,
    /// The server had rejected the request, and the user wants to go on. So everything went out
    /// that a server could dislike: images and replies in their original form.
    Repair,
}

/// How long the model thought.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thought {
    pub started: Timestamp,
    pub millis: u64,
}
