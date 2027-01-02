//! The agent loop of one session, as a state machine: [`Input`]s in, [`Action`]s and [`Event`]s
//! out. It does nothing by itself, reads no clock and never waits, so tests can replay any
//! situation.
//!
//! The host usually doesn't use [`Agent`] directly but the session in `sepulkit-store`, which
//! saves the records before it hands out the rest.
//!
//! # Rules for whoever drives an agent
//!
//! 1. **Save, then act.** Everything in [`Step::output`] is based on [`Step::records`], so save
//!    those first, in one transaction. If saving fails, do nothing from that step.
//! 2. **Report everything that was started.** Each [`Action::Ask`], [`Action::Check`],
//!    [`Action::Run`] and [`Action::Consult`] needs its answer, also if the code behind it panics.
//!    Otherwise the turn waits forever. The same goes for the end of whatever a call has left in the
//!    background.
//! 3. **Never run anything on your own.** What a crash has interrupted is settled when the agent
//!    is restored.
//!
//! # Turns
//!
//! Every prompt that gets to the model starts a turn, and the turn has the ID of the prompt. So the
//! conversation is a plain list of turns.
//!
//! If somebody [steers](Delivery::Steer) a running agent, nothing begins any more from the moment on
//! that the prompt is saved. It may say that the next call would be wrong. What's running goes on in
//! the background, or comes to its end if it can't do that. A reply that the model is writing [makes
//! way](#a-reply-that-makes-way). Then the calls that haven't begun get a result that says so, the turn
//! ends as [`TurnEnd::Steered`], and the next one takes over, all in one step. The agent decides then
//! which of these calls are still right. If it wasn't done, a note says so, because a prompt alone looks
//! like the next task.
//!
//! A turn that completes is followed by the next waiting prompt. After any other end the waiting
//! prompts stay where they are: the user may want to change them first. A prompt that arrives
//! then, or a waiting one that's changed or [started](Input::StartPrompt), starts at once, and
//! the others follow. All of this is only about prompts of the same [work](#what-others-do-in-a-session).
//!
//! # A reply that makes way
//!
//! A single reply can take many minutes, often for one long thought. So if somebody steers,
//! [`Action::MakeWay`] asks for its end as soon as the piece is finished that the model is at. What
//! there is by then is a reply like any other, also if it's only a thought, but it has a
//! [reason of its own](crate::message::StopReason::made_way) for its end. It's saved together with
//! everything that follows from it, so nothing can come in between.
//!
//! If the prompt goes away before that, the reply goes on as if nothing had happened. If it goes away too
//! late, the same turn goes on from there, after a note if there's nothing else to go on with.
//!
//! Whether a server takes such a reply back only shows with the next request. And if a thought is all
//! there is, Claude may refuse to say what it has found out so far, because it doesn't talk about its
//! thoughts. Notes on both sides of the prompt ask for results instead. If that isn't enough, it gets
//! the same again without the original of that reply, and a note says in words what it was thinking. Whoever else can't read the original gets that note, too: other models, and the
//! same one in a fresh stretch. If somebody steers several times in a row, that's about all such replies
//! since the last complete one, because no model has said yet what came of them. If it was the server, the
//! replies of this model come to their end from then on, until the host ends.
//!
//! # In the background
//!
//! A call can return although something of it [goes on](crate::tool::ToolOutcome::background). Either
//! the model wanted that, or nobody could wait any longer, because somebody steers or the host hands
//! over. Its [end](Input::BackgroundEnded) becomes a note, and both are saved in the same step. If a
//! turn is running, the model gets the note with the next request, unless the result of a call says the
//! same word for word, because the agent has waited for that. If no turn is running, the end of a
//! [task](crate::tool::Background::Task) starts one, a [moment](Limits::gather) later, so that others
//! can come along. The end of a [server](crate::tool::Background::Server) waits for the next prompt.
//!
//! Some tasks never end, because they hang or run in circles, or because the model has taken a server for one. So the
//! agent hears once that a task is [silent](Input::BackgroundSilent), or that it goes on for much too long. From then
//! on, it doesn't wait for that one any more.
//!
//! After a turn that was stopped or has failed, no end of the same work starts another one. Stopping a
//! turn doesn't stop what goes on in the background, only [somebody](Stopped) who doesn't want that any
//! more does. After a crash, all of it is gone, and nothing is started again, but the agent hears that,
//! too. Only what one host has handed over to the next [goes on](Saved::alive), and
//! [from then on](Input::BackgroundMoved), only that one can stop it.
//!
//! # What others do in a session
//!
//! A session can also be the place for something that has nothing to do with what its user does there,
//! such as the run of an automation. So each prompt says whose [work](Prompt::work) it is, and its turn
//! and everything that this leaves in the background belong to the same one. The conversation is one for
//! all of them, but no turn does the work of two: if something ends that isn't of the running turn's
//! work, it waits and gets a turn of its own.
//!
//! Each of them also has its own end. If a turn fails, or the model refuses to go on, or somebody stops it,
//! then this work is [broken off](Agent::is_broken_off): nothing of it starts by itself until somebody goes
//! on with it. For all others, nothing has happened. A work can also have a [limit](Input::Halt), and then
//! its turns fail.
//!
//! Only the user can take over what somebody else does here. They do so if they steer its turn, or say
//! something after they've stopped it, or right after it has failed. That comes before everything else, and
//! whatever else they say has its usual place. From then on, everything is theirs that it has left, or that still
//! comes for it. What's only waiting until the model can be reached again isn't over, so nobody takes that over.
//!
//! Another [agent](Prompt::from_agent) can't do any of this. What it writes waits for the end of the turn,
//! unless it's about the same work, and brings nothing back that waits for the user after a stop, or after a
//! failure of their own turn. If it's about a run that has begun here and that they've stopped, it waits until they
//! say something. In all other cases, it starts, and whatever was there before stays behind as a work of its own,
//! under the ID of the turn that has ended.
//!
//! All of this is about what the user says after that end. What they had written before is no answer to it. So
//! it waits as well if it's for the same work, and otherwise it keeps its place.
//!
//! # Trouble with the server
//!
//! A failed request is sent again after a pause that doubles each time and is never shorter than
//! what the server asked for. The count and the pause survive a restart. When all
//! [retries](Limits::retries) are used up, the turn fails, and
//! [`Input::Resume`] starts over with a fresh budget. The user can cut a pause short by choosing
//! another model, or by stopping the turn and sending something new.
//!
//! If the model refuses to go on, the turn ends. With the next prompt it still gets everything,
//! because the user may want to talk about it. But some models, such as Claude, then refuse
//! everything else, too. So if a model refuses again, what was refused before goes out, and the
//! model gets another try. A fresh stretch never has it. For another model, all of it stays, because
//! it can be the very task that this one is at.
//!
//! This only helps if the reason is newer than the last answer of any model. If it's older, for example
//! because another model had no problem with it, the user has to go on with that one. A reply that has
//! made way counts like an answer here, although it proves nothing: what was finished never goes out.
//!
//! A reply without calls isn't always the end of a turn. If the output limit cut it off, if the
//! model announced a call but made none, or if it's empty, the model is asked to go on.
//!
//! # While nobody asks anything
//!
//! Some servers forget a conversation after an hour, and then all of it costs the full price again.
//! If the host has switched [`Agent::keeps_cache`] on, the agent sends the last request once more
//! before that, see [`Action::Refresh`]. That's no turn and changes nothing in the conversation.
//!
//! What another agent or an automation has started is only kept for some minutes, because that's cheaper, and
//! hardly anybody comes back to it. There, the same happens while the agent is at work or waits for a task, and
//! never after that.
//!
//! # Others who have a say
//!
//! Extensions can follow what an agent does. If the host has some, it switches
//! [`Agent::consults`] on. Then the agent asks before each request and before a turn completes, and
//! waits for the answer. What they say goes to the model as notes, after everything it already has.
//! After [three of them](MOST_REMINDERS), a turn completes in any case.
//!
//! That somebody was asked is saved before it happens. So nobody hears about the same call twice,
//! not even after a crash, and what they wanted to say may get lost then.
//!
//! # Rights that end
//!
//! Prompts, answers to questions and the wish to go on with a turn can come from another device, and
//! that one may get lost. So the host says with which [right](crate::id::GrantId) each of them
//! comes, see [`Agent::handle_for`], and it's saved with what follows. When the right is gone, the
//! host looks which ones are still [in use](Agent::grants), also in a session that was just opened,
//! and [takes back](Input::TakeBack) what's left of that. An older version of Sepulkit doesn't know
//! about this, and just goes on.
//!
//! # Showing a session through AHP
//!
//! | Event | AHP action |
//! |---|---|
//! | [`TurnStarted`](Event::TurnStarted) | `chat/turnStarted`. If `waited`, `queuedMessageId` is the turn's ID too |
//! | [`TurnResumed`](Event::TurnResumed) | `chat/turnResume` |
//! | [`TurnEnded`](Event::TurnEnded) | `chat/turnComplete` for `Completed`, `Steered` and `Refused`, `chat/turnCancelled` for `Stopped` and `Unfinished`, `chat/error` with `resumable: true` for `Failed` |
//! | [`ItemAdded`](Event::ItemAdded) | `chat/responsePart`, for a call `chat/toolCallStart` |
//! | [`TextAdded`](Event::TextAdded) | `chat/delta`, for thinking `chat/reasoning` |
//! | [`PictureAdded`](Event::PictureAdded) | `chat/responsePart` with a `contentRef`. What follows of the text is a part of its own |
//! | [`ThinkingEnded`](Event::ThinkingEnded) | `chat/reasoning` with a `duration` and no text |
//! | [`ArgumentsAdded`](Event::ArgumentsAdded) | `chat/toolCallDelta` |
//! | [`CallChanged`](Event::CallChanged) | See below |
//! | [`ItemsDropped`](Event::ItemsDropped) | None. AHP can't take back a part. `chat/truncated` and a new `chat/turnStarted` with the same ID do it |
//! | [`UsageChanged`](Event::UsageChanged) | `chat/usage` |
//! | [`Retrying`](Event::Retrying), [`Summarising`](Event::Summarising) | `chat/activityChanged` |
//! | [`PromptWaiting`](Event::PromptWaiting) | `chat/pendingMessageSet` |
//! | [`PromptRemoved`](Event::PromptRemoved) | `chat/pendingMessageRemoved` |
//! | [`PromptsOrdered`](Event::PromptsOrdered) | `chat/queuedMessagesReordered` |
//! | [`BackgroundChanged`](Event::BackgroundChanged) | `chat/backgroundWorkSet` and `chat/backgroundWorkRemoved` |
//!
//! | State of a call | AHP action |
//! |---|---|
//! | [`Planned`](CallState::Planned) | None, it stays `streaming` |
//! | [`NeedsApproval`](CallState::NeedsApproval) | `chat/toolCallReady` without `confirmed` |
//! | [`Approved`](CallState::Approved) | `chat/toolCallConfirmed` |
//! | [`Running`](CallState::Running) | `chat/toolCallReady` with `confirmed: "not-needed"`, or nothing if it was `Approved` before |
//! | [`Ended`](CallState::Ended) | `chat/toolCallComplete`. For `Denied`, `chat/toolCallConfirmed` with `approved: false`, and the same for `Skipped` with `reason: "skipped"`. A call that never got to `Running` needs a `chat/toolCallReady` first |
//!
//! `toolCallId` is the [`ExecutionId`](crate::id::ExecutionId), never the ID from the model's
//! server, because that may not be unique.

mod adopt;
mod bytes;
mod context;
mod ids;
mod input;
mod keep;
mod kept;
mod machine;
mod output;
mod record;
mod reply;
mod retell;
mod said;
mod state;
mod turn;
mod words;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

pub use self::{
    adopt::Adoption,
    context::recording_tokens,
    input::{
        BackgroundEnd, Decision, Delivery, Input, ModelChoice, Prompt, Refusal, Stopped, Taken,
    },
    kept::{Kept, NextRequest, TimesKept},
    machine::{Agent, MOST_REMINDERS, NoBeginning, Saved, UnderWay},
    output::{Action, DoneCall, Event, Matter, Moment, Output, Step, Work},
    record::{
        CallEnd, CallEnded, Changed, Entry, Failure, FailureKind, LARGEST_SHOWN, LeftOut, Missing,
        NoteReason, Origin, Pictures, Record, Saying, Stretch, StretchReason, Thinking, Thought,
        TurnEnd,
    },
    state::{Carried, InBackground, KnownPrompt, Left},
    turn::{Call, CallResult, CallState, Ended, Item, PartId, Turn, TurnHead, texts_of},
    words::{from_automation, instead_of},
};
use crate::tool::ToolSpec;

/// The folders that a system prompt depends on, and whether the user trusts them.
pub type Trust = BTreeMap<String, bool>;

/// What an agent works with. It can differ from one start of the host to the next.
#[derive(Clone, Debug)]
pub struct Setup {
    /// The system prompt. A change only counts from the next stretch on, so that the prompt cache
    /// stays valid.
    pub system: Arc<str>,
    /// What the user trusts, as far as that decides what's in the system prompt. If they change
    /// their mind about one of these folders, a fresh stretch starts, because then other
    /// instructions count.
    pub trust: Trust,
    /// The tools. If they change, a fresh stretch starts, because the model has to know.
    pub tools: Arc<[ToolSpec]>,
    /// What they said about themselves in earlier versions, if that still holds. A stretch that has started with one of
    /// these goes on.
    pub earlier: Arc<[ToolSpec]>,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// The most tokens a request may have, if the model's own
    /// [limit](ModelChoice::context_limit) isn't lower.
    pub context: u64,
    /// The same after a break of at least an hour, if the server doesn't have the conversation in
    /// its [cache](ModelChoice::cache_minutes) any more.
    pub after_break: u64,
    /// The least tokens of a conversation that stays in the server's cache while nobody asks
    /// anything, see [`Action::Refresh`]. With less, too little would be lost.
    pub kept_from: u64,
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
    /// When something has ended in the background, how long the agent waits for others before it starts
    /// a turn about it.
    pub gather: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            context: u64::MAX,
            after_break: 200_000,
            kept_from: 50_000,
            parallel_calls: 8,
            retries: 8,
            first_wait: Duration::from_secs(1),
            longest_wait: Duration::from_secs(120),
            hint_after: 5,
            end_after: 8,
            stop_grace: Duration::from_secs(20),
            gather: Duration::from_secs(2),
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
