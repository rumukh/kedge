//! What gets saved.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Trust,
    input::{ModelChoice, Prompt},
    state::Carried,
    words,
};
use crate::{
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{AssistantMessage, InText, Message, Part, Picture, Usage, UserMessage},
    model::{ModelError, ModelErrorKind},
    time::Timestamp,
    tool::{Background, ToolSpec},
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
/// skips the kinds it doesn't know, see [`Record::KINDS`]. A new kind must therefore never change
/// what the model gets, what's waiting or what's running. Use one of the existing kinds for that.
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
        /// See [`Prompt::extra`].
        #[serde(default, skip_serializing_if = "Value::is_null")]
        extra: Value,
        /// See [`Prompt::work`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        work: Option<PromptId>,
    },
    TurnResumed {
        turn: PromptId,
        /// With which right, see [`Prompt::by`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<GrantId>,
    },
    /// The user wants the turn to end. Saved at once, so that a restart doesn't bring it back.
    StopWanted {
        turn: PromptId,
        /// Only this turn is over, because somebody [may not](super::Input::TakeBack) want it any more.
        /// The user hasn't stopped anything, so whatever comes next still starts by itself.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        goes_on: bool,
    },
    TurnEnded {
        turn: PromptId,
        end: TurnEnd,
    },

    /// Sepulkit told the model something.
    Noted {
        /// If it came as a [note](super::Delivery::Note).
        prompt: Option<PromptId>,
        message: UserMessage,
        why: NoteReason,
    },
    /// From here on the model gets this stretch and what follows, but nothing older.
    StretchStarted(Box<Stretch>),

    /// A request goes to another model than the one before, or with another effort. The first one of
    /// each stretch does, too. Saved before it's sent, because its server may have it in its cache
    /// even if there's never a reply.
    Asked {
        model: String,
        effort: Option<String>,
    },
    /// A complete reply.
    Replied {
        request: RequestId,
        reply: AssistantMessage,
        /// One for each tool call, in the same order.
        calls: Vec<ExecutionId>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        thinking: Thinking,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pictures: Pictures,
    },
    /// What the model had written when the user stopped it, without unfinished calls.
    CutShort {
        request: RequestId,
        reply: AssistantMessage,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        thinking: Thinking,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pictures: Pictures,
    },
    RequestFailed {
        failure: Failure,
        /// When the request is sent again. `None` if something else has to happen first.
        retry_at: Option<Timestamp>,
        /// What it has used all the same.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        /// How many bytes it had, if those were [too many](FailureKind::TooManyBytes).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
        /// The server has rejected it, and the images and recordings in there that this model has never
        /// answered to are the most likely reason. So no model gets those any more, and a
        /// [note](NoteReason::WentOut) says so. Earlier versions start a
        /// [fresh stretch](StretchReason::Repair) after this.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        without_files: bool,
        /// The user had already chosen another model, which comes next. So this says nothing about the next
        /// request.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        of_another: bool,
    },

    ApprovalWanted {
        call: ExecutionId,
        title: String,
        read_only: bool,
        reason: String,
        /// See [`CallCheck::details`](crate::tool::CallCheck::details).
        #[serde(default, skip_serializing_if = "Value::is_null")]
        details: Value,
    },
    Approved {
        call: ExecutionId,
        /// With which right, see [`Prompt::by`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<GrantId>,
    },
    /// Saved before the call runs. From here on it's never run again.
    CallStarted {
        call: ExecutionId,
        title: String,
        read_only: bool,
    },
    CallEnded(CallEnded),
    /// What a call has left [in the background](CallEnded::background) has ended. If the agent has to
    /// know that, a [note](super::Prompt::ended) follows in the same step.
    BackgroundEnded {
        call: ExecutionId,
        end: CallEnd,
        /// For the user interface, such as an exit code.
        #[serde(default, skip_serializing_if = "Value::is_null")]
        details: Value,
    },
    /// Others were asked whether they have something to say, see
    /// [`Action::Consult`](super::Action::Consult). Saved before that, so that nobody is asked about
    /// the same twice.
    Consulted,
    /// A request is sent once more now, so that the server keeps the conversation in its cache, see
    /// [`Action::Refresh`](super::Action::Refresh). Saved before that, so that no other host does the same.
    Refreshing {
        request: RequestId,
        /// The one that it repeats.
        again: RequestId,
    },
    /// What has come of that.
    Refreshed {
        request: RequestId,
        /// The turn that needs it, or that has left a task for which the agent waits. `None` if it's only for the
        /// time after that, and then it isn't a part of any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<PromptId>,
        /// `None` if it failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<FailureKind>,
    },
    /// A model was asked something that isn't in the conversation. Either by a command of this agent, see
    /// [`Input::Spent`](super::Input::Spent), which counts for the turn in which the command has started. Or for a
    /// summary that takes several requests. This is for all of them but the last one.
    Spent {
        /// `None` if nobody knows, or if it's for a summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<ExecutionId>,
        /// Something in the background can ask long after the end of its turn. `None` is the running one, or
        /// else the last one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<PromptId>,
        model: String,
        usage: Usage,
    },
    /// What has become of the files and the tests in a turn, as far as the host has seen that. It's only for people, and
    /// the model never gets it.
    Changed(Box<Changed>),
}

impl Record {
    /// The names of all kinds, as they're stored.
    pub const KINDS: [&str; 24] = [
        "model_chosen",
        "prompt_accepted",
        "prompt_removed",
        "prompts_ordered",
        "turn_started",
        "turn_resumed",
        "stop_wanted",
        "turn_ended",
        "noted",
        "stretch_started",
        "asked",
        "replied",
        "cut_short",
        "request_failed",
        "approval_wanted",
        "approved",
        "call_started",
        "call_ended",
        "background_ended",
        "consulted",
        "refreshing",
        "refreshed",
        "spent",
        "changed",
    ];
}

/// See [`Record::Changed`]. Only the host knows what its parts mean.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// The turn that has ended with it.
    pub turn: PromptId,
    /// If it's about several turns, this was the first one. Whatever those have said before doesn't count any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PromptId>,
    /// What people see at once.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
    /// When the turn ended, the host was still looking. So this comes after that, and maybe after other turns. It
    /// replaces the one that had come in time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_late: bool,
    /// Everything else, as JSON. It can be long, so a [`Turn`](super::Turn) from the disk doesn't have it.
    #[serde(skip)]
    pub all: Arc<str>,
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
    /// What it shows to the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pictures: Vec<Picture>,
    /// What the tool wants to remember.
    pub state: Option<Value>,
    /// With which right somebody has said what to do instead, see [`Prompt::by`]. For the agent,
    /// that's as good as a prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    /// Something of it goes on without the call. Its end is a record of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Files with instructions that are settled since this call: the agent was told about them, has read
    /// them or doesn't need them. The next stretch forgets that, because it may not have the text any more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// Never saved.
    #[serde(skip)]
    pub left_out: LeftOut,
}

impl CallEnded {
    /// What the user has said when they didn't allow it.
    pub fn objection(&self) -> Option<&str> {
        match (self.end, &self.parts[..]) {
            (CallEnd::Denied, [Part::Text(result), ..]) => words::objection(result),
            _ => None,
        }
    }

    /// It never ran. The text says why.
    pub(super) fn unrun(call: ExecutionId, end: CallEnd, text: String) -> Self {
        Self {
            call,
            end,
            is_error: true,
            parts: vec![Part::Text(text)],
            details: Value::Null,
            pictures: Vec::new(),
            state: None,
            by: None,
            background: None,
            instructions: Vec::new(),
            left_out: LeftOut::default(),
        }
    }
}

/// The size of what's missing in a call's result, in bytes. Zero means that it isn't missing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub parts: u64,
    pub details: u64,
}

/// Outputs of more bytes than this are left out where a whole turn is shown, so that a turn with
/// hundreds of calls stays small. It counts for the parts and the details separately, as JSON.
pub const LARGEST_SHOWN: usize = 2_000;

/// So many images and recordings of a call are shown with its turn. They're only references, and people want
/// to see them without opening anything.
const MOST_IMAGES_SHOWN: usize = 100;

impl LeftOut {
    /// Empties whatever is larger than [`LARGEST_SHOWN`]. Only images and recordings stay.
    pub fn from_large(parts: &mut Vec<Part>, details: &mut Value) -> Self {
        let large = |json: serde_json::Result<Vec<u8>>| {
            let size = json.map_or(0, |json| json.len());
            if size > LARGEST_SHOWN { size as u64 } else { 0 }
        };
        let images = parts.iter().filter(|part| part.blob().is_some());
        let images: Vec<Part> = images.take(MOST_IMAGES_SHOWN).cloned().collect();
        let mut left_out = Self::default();
        if images.len() < parts.len() {
            left_out.parts = large(serde_json::to_vec(parts));
        }
        if left_out.parts > 0 {
            *parts = images;
        }
        left_out.details = large(serde_json::to_vec(details));
        if left_out.details > 0 {
            *details = Value::Null;
        }
        left_out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallEnd {
    /// It was cancelled while it ran. Its output may be incomplete.
    Cancelled,
    /// Sepulkit died while it ran, or it didn't react when it was cancelled. Nobody knows what it
    /// has done.
    Unknown,
    /// The user didn't allow it. It never ran.
    Denied,
    /// It couldn't run, for example because its arguments were broken.
    NotRun,
    /// It never got its turn, because the user stopped the agent, because a new prompt
    /// [came first](super::Delivery::Steer), or because the model declined to go on.
    Skipped,
    /// Another program was still running it when this conversation was imported.
    Unfinished,
    /// The tool came to its end, with or without an error.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Finished,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    /// The agent has finished.
    Completed,
    /// The user has steered the agent. The next turn takes over.
    Steered,
    /// The model declined to go on.
    Refused,
    /// Something went wrong. [`Input::Resume`](super::Input::Resume) goes on from here.
    Failed(Failure),
    /// Nothing went wrong, and nobody stopped it, but there's no more of it. The conversation comes
    /// from another program, which was still at work or was closed. A [note](NoteReason::Unfinished)
    /// before this says so.
    Unfinished,
    /// Whoever wanted it [may not](super::Input::TakeBack) do that any more. Nobody has stopped anything else.
    TakenBack,
    /// The user stopped it.
    // Also stands for anything a newer version may add, so it has to come last. Nothing starts by
    // itself after this.
    #[serde(other)]
    Stopped,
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
    /// See [`ModelErrorKind::TooManyBytes`].
    TooManyBytes,
    Rejected,
    NotAllowed,
    NoModel,
    Protocol,
    /// The replies kept ending too early, mostly because of the output limit.
    OutputLimit,
    /// The agent kept making the same failing call.
    Repeating,
    /// Somebody had set a limit for what it may cost, see [`Input::Halt`](super::Input::Halt).
    Limit,
    /// Something wasn't there that it [needs](super::Prompt::missing).
    Missing,
    /// Something that only a newer version knows.
    #[serde(other)]
    Other,
}

impl FailureKind {
    /// Whether the model couldn't be reached. That has nothing to do with the prompt, and passes.
    pub fn is_outage(self) -> bool {
        matches!(
            self,
            Self::Connection | Self::Unavailable | Self::RateLimited
        )
    }
}

impl From<ModelErrorKind> for FailureKind {
    fn from(kind: ModelErrorKind) -> Self {
        match kind {
            ModelErrorKind::SignInNeeded => Self::SignInNeeded,
            ModelErrorKind::RateLimited => Self::RateLimited,
            ModelErrorKind::Unavailable => Self::Unavailable,
            ModelErrorKind::Connection => Self::Connection,
            ModelErrorKind::InputTooLong => Self::InputTooLong,
            ModelErrorKind::TooManyBytes => Self::TooManyBytes,
            ModelErrorKind::Rejected => Self::Rejected,
            ModelErrorKind::NotAllowed => Self::NotAllowed,
            ModelErrorKind::NoModel => Self::NoModel,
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
    /// The agent repeats itself.
    Repeating,
    /// A reply without calls ended too early: the output limit cut it off, the model announced a
    /// call but made none, or there was nothing in it. So the model was asked to go on.
    CutOff,
    /// The user stopped the turn. Clients that show the end of the turn don't need this.
    Stopped,
    /// A prompt that [steers](super::Delivery::Steer) came before the agent was done. The same goes for
    /// this one.
    Steered,
    /// What the model was thinking when it had to [make way](crate::message::StopReason::made_way), in
    /// words. From here on, no model gets the original of that reply any more. With both of them, Claude
    /// takes a question about its work for one about its thoughts, and refuses.
    LastThought,
    /// The server has rejected a request, so the images and recordings that were new in it
    /// [aren't there any more](Record::RequestFailed::without_files).
    WentOut,
    /// Somebody who was [consulted](super::Action::Consult) had something to say.
    Advice,
    /// The same, but it only tells the model what it can do. Users don't need to read it.
    News,
    /// Why there's no more of a turn that's [unfinished](TurnEnd::Unfinished).
    Unfinished,
    /// Something that went on [in the background](crate::tool::Background) has ended, or is
    /// [silent](super::InBackground::is_silent).
    Background,
    /// The user has [allowed everything](super::Input::AllowAll), so nobody is asked about calls.
    AllowsAll,
    /// They're asked again.
    AsksAgain,
    /// It came as a [note](super::Delivery::Note).
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Prompt,
}

/// Everything a model gets until the next stretch starts, except what follows this record.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stretch {
    pub why: StretchReason,
    pub system: Arc<str>,
    /// See [`Setup::trust`](super::Setup::trust). Earlier versions didn't save it.
    #[serde(default, skip_serializing_if = "Trust::is_empty")]
    pub trust: Trust,
    pub tools: Arc<[ToolSpec]>,
    pub history: Vec<Arc<Message>>,
    /// How many old tool outputs were cleared.
    pub cleared: u32,
    /// How many images went out, with an output or alone. Earlier versions didn't count these.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cleared_images: u32,
    /// The same for recordings.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cleared_recordings: u32,
    /// What the summary has used, if the model wrote one for this stretch.
    pub summary: Option<Usage>,
    /// Where the history has the summary of everything older, which may come from an earlier
    /// stretch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_at: Option<usize>,
    /// Which messages of the history are results of calls that the user didn't allow.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub against: Vec<usize>,
    /// Where the user's words in the history come from. Earlier versions didn't save it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sayings: Vec<Saying>,
    /// Whether the server only has to keep this for a [short time](crate::model::ModelRequest::short_cache).
    /// That stays until the next stretch, because nothing that was written for a short time can be kept for a
    /// long one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub short_cache: bool,
    /// The rest of the state, so that nothing before this record has to be read again.
    pub carried: Carried,
}

impl Stretch {
    /// Only what a [`Turn`](super::Turn) shows of it.
    pub fn outline(&self) -> Self {
        Self {
            why: self.why,
            system: Arc::from(""),
            trust: Trust::new(),
            tools: Arc::from([]),
            history: Vec::new(),
            cleared: self.cleared,
            cleared_images: self.cleared_images,
            cleared_recordings: self.cleared_recordings,
            summary: self.summary,
            summary_at: None,
            against: Vec::new(),
            sayings: Vec::new(),
            short_cache: self.short_cache,
            carried: Carried::new(self.carried.model.clone()),
        }
    }
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// Words of the user in the history of a [`Stretch`]. If some are missing there, a note says so and has the
/// command that shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saying {
    /// The message that has them, or the note.
    pub place: usize,
    pub origin: Origin,
    /// It's a note: between this one and another one, not everything is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<Missing>,
}

/// Where the user has said something.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// Counts all that they've said in this conversation, as far as this version knows it. Times don't always
    /// grow.
    pub number: u32,
    pub turn: PromptId,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Missing {
    /// How many are missing. Others in that time are only cut, or still whole.
    pub count: u32,
    pub last: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StretchReason {
    /// The first request of the session.
    First,
    /// Sepulkit has other tools now.
    NewTools,
    /// The user has changed their mind about which folders they trust, so other instructions count.
    /// Earlier versions read this as [`Full`](Self::Full).
    NewTrust,
    /// Otherwise it wouldn't have gone on, so everything went out that could be the reason. If the
    /// server had rejected the request, that's images and replies in their original form. If the
    /// model kept refusing, it's what the model had refused first.
    Repair,
    /// The model couldn't have taken it any more. Either its server has said so, or the model is a
    /// smaller one than before.
    TooLong,
    /// After a long break, the server's cache had nothing of the conversation any more. All of it
    /// would have cost the full price again, so it was a good moment to make it smaller. Earlier
    /// versions read this as [`Full`](Self::Full).
    Break,
    /// The conversation had reached its [limit](super::ModelChoice::context_limit), or the one for its
    /// [bytes](super::ModelChoice::max_request_bytes). That's normal upkeep, and the model could have taken
    /// more.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Full,
}

/// How long the model thought each time, by the [index](super::PartId::index) of the item.
pub type Thinking = BTreeMap<u32, Thought>;

/// The pictures that the texts of a reply name, by the [index](super::PartId::index) of the item. In
/// each text, they're in the order of their places.
pub type Pictures = BTreeMap<u32, Vec<InText>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thought {
    pub started: Timestamp,
    pub millis: u64,
}

impl Thought {
    pub fn took(&self) -> Duration {
        Duration::from_millis(self.millis)
    }
}
