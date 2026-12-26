//! The agent loop of one session, as a state machine: [`Input`]s in, [`Action`]s and [`Event`]s
//! out. It does nothing by itself, reads no clock and never waits, so tests can replay any
//! situation.
//!
//! The host usually doesn't use [`Agent`] directly but the session in `kedge-store`, which
//! saves the records before it hands out the rest.
//!
//! # Rules for whoever drives an agent
//!
//! 1. **Save, then act.** Everything in [`Step::output`] is based on [`Step::records`], so save
//!    those first, in one transaction. If saving fails, do nothing from that step.
//! 2. **Report everything that was started.** Each [`Action::Ask`], [`Action::Check`] and
//!    [`Action::Run`] needs its answer, also if the code behind it panics. Otherwise the turn
//!    waits forever.
//! 3. **Never run anything on your own.** What a crash has interrupted is settled when the agent
//!    is restored.
//!
//! # Turns
//!
//! Every prompt that gets to the model starts a turn, and the turn has the ID of the prompt. If
//! the user steers a running agent, its turn ends as [`TurnEnd::Steered`] at the end of the
//! step, and the next one takes over. So the conversation is a plain list of turns.
//!
//! A turn that completes is followed by the next waiting prompt. After any other end the waiting
//! prompts stay where they are: the user may want to change them first. A prompt that arrives
//! then, or a waiting one that's sent again, starts at once, and the others follow.
//!
//! # Showing a session through AHP
//!
//! | Event | AHP action |
//! |---|---|
//! | [`TurnStarted`](Event::TurnStarted) | `chat/turnStarted`. If `waited`, `queuedMessageId` is the turn's ID too |
//! | [`TurnResumed`](Event::TurnResumed) | `chat/turnResume` |
//! | [`TurnEnded`](Event::TurnEnded) | `chat/turnComplete` for `Completed`, `Steered` and `Refused`, `chat/turnCancelled` for `Stopped`, `chat/error` with `resumable: true` for `Failed` |
//! | [`ItemAdded`](Event::ItemAdded) | `chat/responsePart`, for a call `chat/toolCallStart` |
//! | [`TextAdded`](Event::TextAdded) | `chat/delta`, for thinking `chat/reasoning` |
//! | [`ThinkingEnded`](Event::ThinkingEnded) | `chat/reasoning` with a `duration` and no text |
//! | [`ArgumentsAdded`](Event::ArgumentsAdded) | `chat/toolCallDelta` |
//! | [`CallChanged`](Event::CallChanged) | See below |
//! | [`ItemsDropped`](Event::ItemsDropped) | None. AHP can't take back a part. `chat/truncated` and a new `chat/turnStarted` with the same ID do it |
//! | [`UsageChanged`](Event::UsageChanged) | `chat/usage` |
//! | [`Retrying`](Event::Retrying) | `chat/activityChanged` |
//! | [`PromptWaiting`](Event::PromptWaiting) | `chat/pendingMessageSet` |
//! | [`PromptRemoved`](Event::PromptRemoved) | `chat/pendingMessageRemoved` |
//! | [`PromptsOrdered`](Event::PromptsOrdered) | `chat/queuedMessagesReordered` |
//!
//! | State of a call | AHP action |
//! |---|---|
//! | [`Planned`](CallState::Planned) | None, it stays `streaming` |
//! | [`NeedsApproval`](CallState::NeedsApproval) | `chat/toolCallReady` without `confirmed` |
//! | [`Approved`](CallState::Approved) | `chat/toolCallConfirmed` |
//! | [`Running`](CallState::Running) | `chat/toolCallReady` with `confirmed: "not-needed"`, or nothing if it was `Approved` before |
//! | [`Ended`](CallState::Ended) | `chat/toolCallComplete`. For `Denied`, `chat/toolCallConfirmed` with `approved: false`. A call that never got to `Running` needs a `chat/toolCallReady` first |
//!
//! `toolCallId` is the [`ExecutionId`](crate::id::ExecutionId), never the ID from the model's
//! server, because that may not be unique.

mod input;
mod output;
mod record;
mod state;
mod turn;

use std::{sync::Arc, time::Duration};

pub use self::{
    input::{Decision, Delivery, Input, ModelChoice, Prompt, Refusal, Taken},
    output::{Action, Event, Output, Step, Work},
    record::{
        CallEnd, CallEnded, Entry, Failure, FailureKind, NoteReason, Record, Stretch,
        StretchReason, Thought, TurnEnd,
    },
    state::{Carried, KnownPrompt},
    turn::{Call, CallResult, CallState, Ended, Item, PartId, Turn, TurnHead},
};
use crate::{
    id::{PromptId, SessionId},
    time::Timestamp,
    tool::ToolSpec,
};

/// What an agent works with. It can differ from one start of the host to the next.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The system prompt. A change only counts from the next stretch on, so that the prompt cache
    /// stays valid.
    pub system: Arc<str>,
    /// The tools. If they change, a fresh stretch starts, because the model has to know.
    pub tools: Arc<[ToolSpec]>,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// The most tokens a request may have. The model's own limit counts too.
    pub context: u64,
    /// How many read-only calls may run side by side.
    pub parallel_calls: usize,
    /// How often a failed request is sent again before the turn fails.
    pub retries: u32,
    /// The wait before the first retry. It doubles each time.
    pub first_wait: Duration,
    /// The longest wait, unless the server asks for more.
    pub longest_wait: Duration,
    /// After this many identical calls in a row, the model gets a hint.
    pub hint_after: u32,
    /// After this many identical failing calls in a row, the turn ends.
    pub end_after: u32,
    /// How long a call may take to stop after it was cancelled because the user stopped the turn.
    pub stop_grace: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            context: 200_000,
            parallel_calls: 8,
            retries: 8,
            first_wait: Duration::from_secs(1),
            longest_wait: Duration::from_secs(120),
            hint_after: 5,
            end_after: 8,
            stop_grace: Duration::from_secs(20),
        }
    }
}

/// What a session is doing, for a list of sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Nothing to do. The last turn is complete or was stopped.
    Idle,
    Working,
    /// A call waits for the user's decision.
    NeedsApproval,
    /// The last turn failed.
    Failed,
}

/// How much of the context is in use, in tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUse {
    /// Partly an estimate, until the next reply.
    pub used: u64,
    /// Beyond this, a fresh stretch starts.
    pub limit: u64,
}

/// The loop of one session. See the [module documentation](self).
#[derive(Debug)]
pub struct Agent {
    _todo: (),
}

/// Everything that was saved about a session, as far as an agent needs it.
#[derive(Clone, Debug, Default)]
pub struct Saved {
    /// Every prompt that was ever accepted.
    pub prompts: Vec<KnownPrompt>,
    /// All records from the last [`Record::StretchStarted`] on, or from the beginning if there is
    /// none.
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("the session has no beginning")]
pub struct NoBeginning;

impl Agent {
    /// Starts a new session, [on hold](Input::Hold).
    ///
    /// `seed` is for the IDs that the agent chooses. It should be random, except in tests.
    pub fn new(
        session: SessionId,
        model: ModelChoice,
        setup: Setup,
        seed: u64,
        now: Timestamp,
    ) -> (Self, Step) {
        let _ = (session, model, setup, seed, now);
        todo!()
    }

    /// Goes on with a saved session, [on hold](Input::Hold).
    ///
    /// Calls that were running have an unknown outcome now. The step says so.
    pub fn restore(
        session: SessionId,
        saved: Saved,
        setup: Setup,
        seed: u64,
        now: Timestamp,
    ) -> Result<(Self, Step), NoBeginning> {
        let _ = (session, saved, setup, seed, now);
        todo!()
    }

    pub fn handle(&mut self, now: Timestamp, input: Input) -> Step {
        let _ = (now, input);
        todo!()
    }

    /// Counts from the next request on, see [`Setup`].
    pub fn set_setup(&mut self, setup: Setup) {
        let _ = setup;
        todo!()
    }

    pub fn status(&self) -> Status {
        todo!()
    }

    /// Whether there's something to do that needs no user. Then the session has to be opened
    /// again after a restart.
    pub fn is_unfinished(&self) -> bool {
        todo!()
    }

    /// Whether nothing is running: no request, no call. On hold, this means that the session can
    /// be closed and handed over.
    pub fn is_at_rest(&self) -> bool {
        todo!()
    }

    pub fn model(&self) -> &ModelChoice {
        todo!()
    }

    /// The running turn.
    pub fn turn(&self) -> Option<PromptId> {
        todo!()
    }

    /// The waiting prompts in their order. Steering ones go first all the same.
    pub fn waiting(&self) -> &[Prompt] {
        todo!()
    }

    /// The calls of the current step that need the user's approval.
    pub fn questions(&self) -> Vec<Call> {
        todo!()
    }

    /// What the model has written of its current reply. It isn't saved yet, so it's missing in a
    /// turn that comes from the disk.
    pub fn unsaved_items(&self) -> Vec<Item> {
        todo!()
    }

    pub fn context(&self) -> ContextUse {
        todo!()
    }
}
