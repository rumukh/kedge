//! What the agent is told.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    record::{CallEnd, Changed, NoteReason},
    state::InBackground,
};
use crate::{
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{Part, Picture, Usage, UserMessage},
    model::{ModelError, ModelErrorKind, ModelInfo, ReplyEvent},
    tool::{CallCheck, ToolOutcome},
};

/// Something that has happened or that someone wants.
///
/// Reports about requests and calls that the agent has given up are ignored, so they may arrive
/// late.
#[derive(Clone, Debug)]
pub enum Input {
    // From the user.
    /// A prompt. If one with this ID is still waiting, this replaces it. If it has already
    /// started, nothing happens, so a prompt can be sent again after a lost connection.
    Prompt(Prompt),
    /// Starts a waiting prompt now, before all others. For those that [stayed](super#turns) after
    /// a turn was stopped or failed. Just sending it again doesn't do that, because a client
    /// also does so after a lost connection.
    StartPrompt(PromptId),
    /// Takes back a prompt that's still waiting.
    RemovePrompt(PromptId),
    /// A new order for the waiting prompts. IDs that aren't waiting are ignored, and prompts
    /// that aren't named go to the end.
    OrderPrompts(Vec<PromptId>),
    /// The answer for a call that [needs approval](super::CallState::NeedsApproval).
    Decide {
        call: ExecutionId,
        decision: Decision,
    },
    /// Ends the running turn. Calls that are running get cancelled first, so it takes a moment.
    Stop {
        turn: PromptId,
    },
    /// This [work](Prompt::work) has used up what it may cost. If a turn of it is running, that one fails
    /// after its current step with [`FailureKind::Limit`](super::FailureKind::Limit) and this message,
    /// unless it's done anyway. Each later one fails before it asks the model. That lasts until one of
    /// them is resumed, or until [`Input::Lift`], and a crash forgets it.
    Halt {
        work: PromptId,
        message: String,
    },
    /// It may cost more now. So [`Input::Halt`] doesn't count for this [work](Prompt::work) any more.
    Lift {
        work: PromptId,
    },
    /// Goes on with the last turn after it [failed](super::TurnEnd::Failed).
    Resume {
        turn: PromptId,
    },
    /// Whether the user has said yes to everything. As long as they have, no call waits for them, and
    /// those that [need approval](super::CallState::NeedsApproval) at the moment go on. The model is told
    /// with the next request. It's off after a start.
    AllowAll(bool),
    /// Counts from the next request on.
    UseModel(ModelChoice),
    /// The session works in another folder now. Its [`Setup`](super::Setup) has to be the new one
    /// already. A fresh stretch starts, because the old system prompt is about the old folder, the
    /// tools forget what they remember, and the model is told with the next request.
    ///
    /// Refused while a turn is running.
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
    /// Nobody has these rights any more. So everything ends that was set going with them, see
    /// [`Agent::handle_for`](super::Agent::handle_for): waiting prompts are removed, the turn is
    /// stopped, and calls that were approved don't run. What others have sent stays, and goes on as
    /// if the rest had never been there.
    TakeBack(Vec<GrantId>),

    // From the model.
    Reply {
        request: RequestId,
        event: ReplyEvent,
    },
    /// The last text of the reply names a picture, as in `![A chart](out/chart.png)`, and the host has
    /// looked for it. Clients show it after everything that's there of the text by now. So this has to
    /// come before anything else of the reply does.
    Picture {
        request: RequestId,
        /// See [`InText`](crate::message::InText).
        address: String,
        picture: Picture,
    },
    /// The request failed, or its stream ended without [`ReplyEvent::Finished`].
    ReplyFailed {
        request: RequestId,
        error: ModelError,
    },

    /// What came of an [`Action::Refresh`](super::Action::Refresh).
    Refreshed {
        request: RequestId,
        result: Result<Usage, ModelErrorKind>,
    },

    /// A command of this agent has asked a model something on its own, and this is what it has used. Nothing of
    /// that is in the conversation.
    Spent {
        call: Option<ExecutionId>,
        model: String,
        usage: Usage,
    },

    // From the tools.
    Checked {
        call: ExecutionId,
        check: Result<CallCheck, String>,
    },
    /// The call has ended, by itself or because it was cancelled. Something of it may go on in the
    /// [background](ToolOutcome::background).
    Ran {
        call: ExecutionId,
        outcome: ToolOutcome,
    },
    /// What this call has left in the background has ended, by itself or because it was
    /// [stopped](super::Action::EndBackground). The outcome is what the agent gets to know.
    BackgroundEnded {
        call: ExecutionId,
        outcome: ToolOutcome,
    },
    /// A [task](crate::tool::Background::Task) has done hardly anything for a long time, or it goes on for
    /// much longer than it should. It may hang, or it never comes to an end, so the agent has to look. This
    /// only counts once: from then on, it doesn't wait for the task any more.
    BackgroundSilent {
        call: ExecutionId,
        /// What the agent gets to know.
        parts: Vec<Part>,
    },
    /// Somebody doesn't want it any more. Like for a call, it takes a moment until it has ended.
    StopBackground {
        call: ExecutionId,
        why: Stopped,
    },
    /// The next host looks after this by now, so its end comes there, and nobody can stop it here any
    /// more. If somebody wanted to do that just before, it goes on all the same. Nothing of this is
    /// saved, because it's the same agent that goes on there.
    BackgroundMoved {
        call: ExecutionId,
    },

    /// What came of an [`Action::Consult`](super::Action::Consult). Each note goes to the model, and
    /// a turn that was about to end goes on. The reasons are [`NoteReason::Advice`] and
    /// [`NoteReason::News`].
    Advised {
        request: RequestId,
        notes: Vec<(NoteReason, UserMessage)>,
    },

    // From the host.
    /// Start nothing new until [`Input::Release`]. What's running goes on. Everything else is
    /// still accepted and saved.
    ///
    /// An agent starts on hold.
    Hold,
    Release,
    /// Cancels what's running, but doesn't end the turn. For a handover that can't wait. Without
    /// [`Input::Hold`], the agent just goes on.
    Interrupt,
    /// Calls that are running go on [in the background](crate::tool::Background), if they can. For a
    /// handover, too.
    Detach,
    /// The time of the last [`Action::Wake`](super::Action::Wake) has come.
    Wake,
    /// The host knows now what had changed in a turn that has ended already. This is only saved. If the host knows it in
    /// time, see [`Step::say_at_end`](super::Step::say_at_end).
    Changed(Box<Changed>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub id: PromptId,
    pub message: UserMessage,
    pub delivery: Delivery,
    /// Counts from the turn on that this prompt starts. `None` leaves the model as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelChoice>,
    /// For the host. The agent never looks at it and gives it back when the turn starts.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
    /// Whose work this is. `None` stands for what somebody does in this session themselves. Otherwise,
    /// it's the prompt with which something else has begun, for example the run of an automation.
    ///
    /// Two of them never mix. What a turn leaves in the background comes back in a turn of the same work.
    /// So everybody knows what one of them has cost, and it can end without the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<PromptId>,
    /// Another agent has written this. So it's no decision about anybody else's work: it doesn't take over
    /// what was broken off, and it can only [steer](Delivery::Steer) a turn of the same work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_agent: bool,
    /// With which right it was sent. The agent fills this in, see
    /// [`Agent::handle_for`](super::Agent::handle_for).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<GrantId>,
    /// Only in notes of the agent itself: this has ended in the background, and the note says how.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<Box<BackgroundEnd>>,
    /// The same, but this goes on and is [silent](InBackground::is_silent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent: Option<ExecutionId>,
    /// Something that it needs isn't there, for example its folder. So its turn fails at once with
    /// [`FailureKind::Missing`](super::FailureKind::Missing) and this message, and no model is asked. Whoever
    /// reads the conversation finds out what should have happened, and can resume it later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
}

/// For whoever shows to the user what an agent hasn't heard yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BackgroundEnd {
    pub what: InBackground,
    pub how: CallEnd,
    /// If somebody has stopped it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Stopped>,
    /// See [`Record::BackgroundEnded`](super::Record::BackgroundEnded).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

/// When a prompt gets to the model.
///
/// If no turn is running, a prompt that arrives starts one at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// As soon as whatever is running has ended, and the model has finished the thought, the text or the
    /// call that it's writing. Nothing else begins before that: calls that haven't run yet are
    /// [skipped](super::CallEnd::Skipped), and a question about one goes away. If it's from
    /// [another agent](Prompt::from_agent) and the turn does somebody else's work, it waits like all others.
    Steer,
    /// Together with the next request, whenever that is. It never starts a turn. Meant for notes
    /// from Sepulkit itself.
    Note,
    /// Together with the next request of the same [work](Prompt::work). If no turn is running, it starts
    /// one, a [moment](super::Limits::gather) later, so that others can come along. It doesn't do that
    /// if this work was [broken off](super::Agent::is_broken_off).
    // An earlier version takes it for the one below, and then it starts a turn, too.
    Wake,
    /// When the agent has finished what it's doing.
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    Queue,
}

impl Prompt {
    /// Whether it's a word of the user about their own work.
    pub(super) fn is_from_user(&self) -> bool {
        self.work.is_none() && !self.from_agent
    }
}

impl Delivery {
    /// Notes wait for the agent, too, but clients only see them when it gets them.
    pub fn is_note(self) -> bool {
        matches!(self, Self::Note | Self::Wake)
    }
}

/// Why something in the background had to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopped {
    /// It knows that already, so it gets no note.
    ByAgent,
    /// For a long time, it has done nothing, and nobody has done anything in the session.
    Forgotten,
    /// The user has put the session away.
    Archived,
    /// It was set going with a right that's gone.
    NoRight,
    /// Sepulkit ends, and nobody can take it over.
    HostEnds,
    // Also stands for anything a newer version may add, so it has to come last.
    #[serde(other)]
    ByUser,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    /// The model gets the message, if there is one, and goes on.
    Deny {
        message: Option<String>,
    },
}

/// A model and what the agent has to know about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub model: String,
    /// One of the model's [`efforts`](ModelInfo::efforts).
    pub effort: Option<String>,
    /// Zero if nobody knows.
    pub max_input_tokens: u64,
    /// See [`ModelInfo::max_request_bytes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_request_bytes: Option<u64>,
    pub accepts_images: bool,
    /// See [`ModelInfo::accepts_audio`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub accepts_audio: bool,
    /// The most input tokens at the normal price, see [`ModelInfo::price_step`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_step: Option<u64>,
    /// Whether the conversation may get so long that every token costs more. `None` if nobody has
    /// said so yet, and then it may not. It only matters for models with a price step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_context: Option<bool>,
    /// See [`ModelInfo::cache_minutes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_minutes: Option<u32>,
    /// See [`ModelInfo::cache_minutes_from_start`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_minutes_from_start: Option<u32>,
    /// See [`ModelInfo::cache_renews`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_renews: bool,
    /// See [`ModelInfo::short_cache_minutes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_cache_minutes: Option<u32>,
}

impl ModelChoice {
    pub fn new(info: &ModelInfo, effort: Option<String>, long_context: Option<bool>) -> Self {
        Self {
            model: info.id.clone(),
            effort,
            max_input_tokens: info.max_input_tokens,
            max_request_bytes: info.max_request_bytes,
            accepts_images: info.accepts_images,
            accepts_audio: info.accepts_audio,
            price_step: info.price_step.map(|step| step.tokens),
            long_context,
            cache_minutes: info.cache_minutes,
            cache_minutes_from_start: info.cache_minutes_from_start,
            cache_renews: info.cache_renews,
            short_cache_minutes: info.short_cache_minutes,
        }
    }

    /// A model that nobody knows anything about.
    pub fn unknown(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            effort: None,
            max_input_tokens: 0,
            max_request_bytes: None,
            accepts_images: true,
            accepts_audio: false,
            price_step: None,
            long_context: None,
            cache_minutes: None,
            cache_minutes_from_start: None,
            cache_renews: false,
            short_cache_minutes: None,
        }
    }

    /// Whether it can take this as it is. Otherwise, it gets a [text](super::instead_of).
    pub fn takes(&self, part: &Part) -> bool {
        match part {
            Part::Text(_) => true,
            Part::Image { .. } => self.accepts_images,
            Part::File { .. } => self.accepts_audio && part.is_recording(),
        }
    }
}

/// How an input was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken {
    Done,
    /// The same had already been done, so nothing has changed.
    Already,
    /// It's about a request or a call that the agent has given up.
    TooLate,
}

/// Why an input was refused. Nothing has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("The prompt is empty.")]
    Empty,
    #[error("The agent has already started on this prompt.")]
    AlreadyStarted,
    #[error("This prompt was taken back. Send it with a new ID.")]
    Removed,
    #[error("There's no such prompt.")]
    UnknownPrompt,
    #[error("The agent is still working on something else.")]
    Busy,
    #[error("This question isn't open any more.")]
    NotOpen,
    #[error("This turn isn't running.")]
    NotRunning,
    #[error("This turn can't be resumed.")]
    NotResumable,
}
