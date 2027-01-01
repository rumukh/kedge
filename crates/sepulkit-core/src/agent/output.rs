//! What the agent wants done and what it tells clients.

use std::time::Duration;

use serde_json::Value;

use super::{
    input::{Delivery, ModelChoice, Prompt, Refusal, Taken},
    record::{Changed, Entry, Failure, Record, TurnEnd},
    turn::{Call, Item, PartId},
};
use crate::{
    id::{ExecutionId, PromptId, RequestId},
    message::{InText, Part, Usage, UserMessage},
    model::ModelRequest,
    time::Timestamp,
};

/// What follows from an [`Input`](super::Input).
#[derive(Debug)]
#[must_use = "the records have to be saved before anything else happens"]
pub struct Step {
    /// Save these in one transaction before you use `output`.
    pub records: Vec<Entry>,
    pub output: Output,
}

impl Step {
    /// For each turn that this step ends, somebody may have something to add. That gets its place right before the end.
    /// The agent never looks at it, so nothing else follows from it.
    pub fn say_at_end(&mut self, mut say: impl FnMut(PromptId, &TurnEnd) -> Option<Changed>) {
        let mut at = 0;
        while at < self.records.len() {
            if let Record::TurnEnded { turn, end } = &self.records[at].record
                && let Some(changed) = say(*turn, end)
            {
                let (turn, changed) = (*turn, Box::new(changed));
                let is_end = |event: &Event| matches!(event, Event::TurnEnded { turn: it, .. } if *it == turn);
                if let Some(place) = self.output.events.iter().position(is_end) {
                    let item = Item::Changed(changed.clone());
                    let event = Event::ItemAdded { turn, item };
                    self.output.events.insert(place, event);
                }
                let entry = Entry {
                    at: self.records[at].at,
                    record: Record::Changed(changed),
                };
                self.records.insert(at, entry);
                at += 1;
            }
            at += 1;
        }
    }
}

#[derive(Debug)]
pub struct Output {
    /// For whoever sent the input.
    pub answer: Result<Taken, Refusal>,
    /// For everyone who's watching the session, in this order.
    pub events: Vec<Event>,
    /// For the host to do, in this order.
    pub actions: Vec<Action>,
}

/// Something the host has to do for the agent.
#[derive(Clone, Debug)]
pub enum Action {
    /// Send this to the model. Report every [`ReplyEvent`](crate::model::ReplyEvent) with
    /// [`Input::Reply`](super::Input::Reply), and a failure with
    /// [`Input::ReplyFailed`](super::Input::ReplyFailed). Don't try again by yourself.
    Ask {
        id: RequestId,
        request: ModelRequest,
    },
    /// Send this only so that the server keeps the conversation in its cache. It's the last request
    /// once more, and nobody wants to see the reply. Report its end with
    /// [`Input::Refreshed`](super::Input::Refreshed). Nothing waits for that, and the next real
    /// request may come in the meantime, or the model may still be replying to the last one.
    Refresh {
        id: RequestId,
        request: ModelRequest,
        /// The server forgets the conversation at this time. After that, this would cost the full
        /// price for nothing, so give it up.
        until: Timestamp,
    },
    /// Somebody has something new to say, or has taken it back. So the reply to this request should make
    /// way for that, or not any more, see [`MakeWay`](crate::model::MakeWay). Its end is reported as
    /// usual, whatever comes of this.
    MakeWay { id: RequestId, is_wanted: bool },
    /// Drop the reply stream of this request, or stop consulting. There's nothing to report.
    Abort { id: RequestId },
    /// Ask whoever may have something to say at this moment, such as the hooks of extensions. Report
    /// it with [`Input::Advised`](super::Input::Advised), also if nobody has. The agent waits for
    /// that, so don't let it take long. Only comes if
    /// [`Agent::consults`](super::Agent::consults) is on.
    Consult { id: RequestId, moment: Moment },
    /// Ask the tool what this call would do, see [`Tool::check`](crate::tool::Tool::check).
    /// Report it with [`Input::Checked`](super::Input::Checked).
    Check(Work),
    /// Run this call, see [`Tool::run`](crate::tool::Tool::run). Report the end with
    /// [`Input::Ran`](super::Input::Ran). It's saved as started and will never be run again.
    Run(Work),
    /// Cancel this call. Its end still has to be reported.
    Cancel { call: ExecutionId },
    /// Nobody can wait for this call any longer, see
    /// [`ToolContext::detach`](crate::tool::ToolContext::detach). Its end still has to be reported,
    /// and if it can't go on in the background, that takes as long as it takes.
    Detach { call: ExecutionId },
    /// Stop what this call has left in the background. Report its end with
    /// [`Input::BackgroundEnded`](super::Input::BackgroundEnded).
    EndBackground { call: ExecutionId },
    /// Send [`Input::Wake`](super::Input::Wake) at this time. This replaces any earlier wish. `None` if the agent
    /// doesn't need that any more.
    Wake { at: Option<Timestamp> },
}

/// A moment in the loop at which others may have something to say.
#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// What others have told the model since then is still in its memory. What they told it before
    /// that may have gone when its memory was full. `None` before the first request of a session.
    pub memory: Option<Timestamp>,
    pub about: Matter,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Matter {
    /// The model gets the next request. That's what's new since its last reply, or since somebody
    /// was consulted.
    Request {
        prompt: Option<UserMessage>,
        calls: Vec<DoneCall>,
    },
    /// The model thinks that it's done.
    End {
        /// How often it was told to go on in this turn.
        notes: u32,
    },
}

/// A call that has run.
#[derive(Clone, Debug, PartialEq)]
pub struct DoneCall {
    pub call: ExecutionId,
    pub tool: String,
    /// JSON, as the model has written it.
    pub arguments: String,
    pub parts: Vec<Part>,
    pub is_error: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    pub call: ExecutionId,
    /// See [`Workplace::request`](crate::tool::Workplace::request).
    pub request: RequestId,
    pub tool: String,
    pub arguments: Value,
    /// What the tool returned as [`ToolOutcome::state`](crate::tool::ToolOutcome::state) last
    /// time.
    pub state: Option<Value>,
    /// See [`ToolContext::approved`](crate::tool::ToolContext::approved).
    pub approved: Option<String>,
    /// What the tool has said about it, see [`CallCheck`](crate::tool::CallCheck). Before it's asked, nobody knows that.
    pub title: String,
    pub read_only: bool,
}

/// A change that clients can show. The [module documentation](super) has the matching AHP
/// actions.
///
/// Everything in here is saved, except for a reply that's still being written.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    TurnStarted {
        turn: PromptId,
        at: Timestamp,
        message: UserMessage,
        model: ModelChoice,
        /// See [`Prompt::extra`].
        extra: Value,
        /// See [`Prompt::work`].
        work: Option<PromptId>,
        /// If something in the background has woken the agent: the turn that has left it there.
        goes_on_from: Option<PromptId>,
        /// Clients saw this prompt as [waiting](Event::PromptWaiting) until now.
        waited: bool,
    },
    /// A failed turn goes on. The failure stays in it, see [`Item::Failed`].
    TurnResumed {
        turn: PromptId,
    },
    TurnEnded {
        turn: PromptId,
        end: TurnEnd,
        took: Duration,
    },

    /// Text and thinking may still grow.
    ItemAdded {
        turn: PromptId,
        item: Item,
    },
    TextAdded {
        turn: PromptId,
        part: PartId,
        text: String,
    },
    /// The text names a picture. What follows of it comes after that.
    PictureAdded {
        turn: PromptId,
        part: PartId,
        picture: InText,
    },
    ThinkingEnded {
        turn: PromptId,
        part: PartId,
        took: Duration,
    },
    /// The model goes on writing the arguments of a call.
    ArgumentsAdded {
        turn: PromptId,
        call: ExecutionId,
        json: String,
    },
    /// The new state of a call.
    CallChanged {
        turn: PromptId,
        call: Call,
    },
    /// The reply broke off before it was complete. These items aren't part of the conversation,
    /// and the model will be asked again.
    ItemsDropped {
        turn: PromptId,
        parts: Vec<PartId>,
        calls: Vec<ExecutionId>,
    },
    /// What the turn has used so far.
    UsageChanged {
        turn: PromptId,
        usage: Usage,
    },
    /// The context is full, and the model writes a summary of the older part.
    Summarising {
        turn: PromptId,
    },
    /// The request failed. The next attempt is at this time.
    Retrying {
        turn: PromptId,
        failure: Failure,
        at: Timestamp,
    },

    /// A prompt waits, or a waiting one has changed.
    PromptWaiting(Prompt),
    /// The user took a waiting prompt back.
    PromptRemoved {
        id: PromptId,
        delivery: Delivery,
    },
    /// The new order of all waiting prompts.
    PromptsOrdered(Vec<PromptId>),
    ModelChosen(ModelChoice),

    /// [What goes on in the background](super::Agent::background) is different now.
    BackgroundChanged,
}
