//! A turn as clients see it.

use std::{fmt, time::Duration};

use serde_json::Value;

use super::record::{
    CallEnd, CallEnded, Changed, Entry, Failure, LeftOut, NoteReason, Pictures, Record, Stretch,
    StretchReason, Thinking, Thought, TurnEnd,
};
use crate::{
    id::{ExecutionId, PromptId, RequestId},
    message::{
        AssistantMessage, AssistantPart, InText, Part, Picture, ToolCall, Usage, UserMessage,
    },
    time::Timestamp,
    tool::Background,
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
    /// See [`Prompt::extra`](super::Prompt::extra).
    pub extra: Value,
    /// See [`Prompt::work`](super::Prompt::work).
    pub work: Option<PromptId>,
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
        /// Those that it names, in the order of their places. All of these are in the text.
        pictures: Vec<InText>,
    },
    Thinking {
        id: PartId,
        text: String,
        started: Option<Timestamp>,
        took: Option<Duration>,
    },
    Call(Call),
    /// Something Sepulkit told the model.
    Note {
        message: UserMessage,
        why: NoteReason,
    },
    /// The model no longer gets everything that came before.
    FreshStretch {
        why: StretchReason,
        /// How many old tool outputs were cleared.
        cleared: u32,
        /// How many images and recordings went out, with them or alone.
        images: u32,
        recordings: u32,
        summarised: bool,
    },
    /// The turn failed here, and later the user resumed it. There's no event for this, because
    /// clients already know it from [`Event::TurnEnded`](super::Event::TurnEnded).
    Failed(Failure),
    /// See [`Record::Changed`]. It comes last. If the turn was resumed after that, there's another one later. If it was
    /// said late, there's no event for it, and only whoever opens the session after that has it here.
    Changed(Box<Changed>),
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
    /// What the user was asked about it, for their client, if there's more than the reason. See
    /// [`CallCheck::details`](crate::tool::CallCheck::details).
    pub asked: Option<Box<Value>>,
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
    /// What it shows to the user.
    pub pictures: Vec<Picture>,
    /// `None` if it never ran.
    pub took: Option<Duration>,
    pub approved: bool,
    /// Something of it went on after that.
    pub background: Option<Background>,
    pub left_out: LeftOut,
}

impl CallResult {
    /// Leaves out large outputs, exactly like a turn that's read from the disk.
    pub fn leave_out_large(&mut self) {
        let left_out = LeftOut::from_large(&mut self.parts, &mut self.details);
        self.left_out.parts += left_out.parts;
        self.left_out.details += left_out.details;
    }
}

impl CallState {
    /// Whether the user has approved the call.
    pub fn is_approved(&self) -> bool {
        match self {
            Self::Approved => true,
            Self::Running { approved, .. } => *approved,
            Self::Ended(result) => result.approved,
            _ => false,
        }
    }
}

impl Call {
    pub(super) fn planned(id: ExecutionId, call: &ToolCall) -> Self {
        Self {
            id,
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
            title: None,
            asked: None,
            state: CallState::Planned,
        }
    }

    pub(super) fn end(&mut self, at: Timestamp, ended: CallEnded) {
        let took = match self.state {
            CallState::Running { since, .. } => Some(at.since(since)),
            _ => None,
        };
        self.state = CallState::Ended(CallResult {
            end: ended.end,
            is_error: ended.is_error,
            parts: ended.parts,
            details: ended.details,
            pictures: ended.pictures,
            took,
            approved: self.state.is_approved(),
            background: ended.background,
            left_out: ended.left_out,
        });
    }
}

impl Turn {
    /// Puts a turn together from its records.
    ///
    /// Takes everything from [`TurnStarted`](super::Record::TurnStarted) on, up to the next turn. After that, it only
    /// takes what its commands have [spent](super::Record::Spent), and what came [late](Changed::is_late). `None` if this
    /// turn isn't in there.
    pub fn from_entries(id: PromptId, entries: impl IntoIterator<Item = Entry>) -> Option<Turn> {
        let mut turn: Option<Turn> = None;
        let mut has_next = false;
        for Entry { at, record } in entries {
            match (&mut turn, record) {
                (
                    Some(turn),
                    Record::Spent {
                        turn: Some(payer),
                        usage,
                        ..
                    }
                    | Record::Refreshed {
                        turn: Some(payer),
                        usage: Some(usage),
                        ..
                    },
                ) => {
                    if payer == id {
                        turn.head.usage += usage;
                    }
                }
                (
                    None,
                    Record::TurnStarted {
                        turn: started,
                        message,
                        model,
                        effort,
                        extra,
                        work,
                    },
                ) if started == id => {
                    turn = Some(Turn {
                        head: TurnHead {
                            id,
                            message,
                            model,
                            effort,
                            extra,
                            work,
                            started: at,
                            ended: None,
                            usage: Usage::default(),
                        },
                        items: Vec::new(),
                    });
                }
                (Some(turn), Record::Changed(changed)) if changed.is_late => {
                    turn.replace_changed(changed);
                }
                (Some(_), Record::TurnStarted { .. }) => has_next = true,
                (Some(turn), record) if !has_next => turn.add(at, record),
                _ => {}
            }
        }
        turn
    }

    fn add(&mut self, at: Timestamp, record: Record) {
        match record {
            Record::TurnResumed { .. } => {
                if let Some(Ended {
                    end: TurnEnd::Failed(failure),
                    ..
                }) = self.head.ended.take()
                {
                    self.items.push(Item::Failed(failure));
                }
            }
            Record::TurnEnded { end, .. } => {
                self.head.ended = Some(Ended {
                    end,
                    took: at.since(self.head.started),
                });
            }
            Record::RequestFailed { usage, .. } => self.head.usage += usage.unwrap_or_default(),
            Record::Spent { usage, .. } => self.head.usage += usage,
            Record::Noted { message, why, .. } => self.items.push(Item::Note { message, why }),
            // Between two turns, it's about the next one.
            Record::StretchStarted(_) if self.head.ended.is_some() => {}
            Record::StretchStarted(stretch) => {
                if let Some(usage) = &stretch.summary {
                    self.head.usage += *usage;
                }
                self.items.extend(Item::fresh_stretch(&stretch));
            }
            Record::Replied {
                request,
                reply,
                calls,
                thinking,
                pictures,
            } => {
                if let Some(usage) = &reply.usage {
                    self.head.usage += *usage;
                }
                let items = reply_items(request, &reply, &calls, &thinking, pictures);
                self.items.extend(items);
            }
            Record::CutShort {
                request,
                reply,
                thinking,
                pictures,
            } => {
                let items = reply_items(request, &reply, &[], &thinking, pictures);
                self.items.extend(items);
            }
            Record::ApprovalWanted {
                call,
                title,
                reason,
                details,
                ..
            } => self.change(call, |call| {
                call.title = Some(title);
                call.asked = asked(&details);
                call.state = CallState::NeedsApproval { reason };
            }),
            Record::Approved { call, .. } => {
                self.change(call, |call| call.state = CallState::Approved);
            }
            Record::CallStarted { call, title, .. } => self.change(call, |call| {
                call.title = Some(title);
                call.state = CallState::Running {
                    since: at,
                    approved: call.state.is_approved(),
                };
            }),
            Record::CallEnded(ended) => self.change(ended.call, |call| call.end(at, ended)),
            Record::Changed(changed) => self.items.push(Item::Changed(changed)),
            _ => {}
        }
    }

    /// It's about this turn or about another one.
    fn replace_changed(&mut self, late: Box<Changed>) {
        let changed = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Changed(changed) => Some(changed),
            _ => None,
        });
        if let Some(changed) = changed.filter(|changed| changed.turn == late.turn) {
            *changed = late;
        }
    }

    fn change(&mut self, id: ExecutionId, change: impl FnOnce(&mut Call)) {
        let call = self.items.iter_mut().rev().find_map(|item| match item {
            Item::Call(call) if call.id == id => Some(call),
            _ => None,
        });
        if let Some(call) = call {
            change(call);
        }
    }
}

impl Item {
    /// The first stretch isn't worth a mention.
    pub(super) fn fresh_stretch(stretch: &Stretch) -> Option<Self> {
        (stretch.why != StretchReason::First).then_some(Self::FreshStretch {
            why: stretch.why,
            cleared: stretch.cleared,
            images: stretch.cleared_images,
            recordings: stretch.cleared_recordings,
            summarised: stretch.summary.is_some(),
        })
    }
}

/// A part of a reply as it's shown: neighbours of the same kind are one, and empty ones are left
/// out. While a reply is being written, nothing says where one ends and the next one starts.
#[derive(Debug)]
pub(super) enum Shown<'a> {
    Text(String),
    Thinking(String),
    Call(&'a ToolCall),
}

pub(super) fn shown(reply: &AssistantMessage) -> Vec<Shown<'_>> {
    let mut items = Vec::new();
    for part in &reply.parts {
        match part {
            AssistantPart::Text(text) if !text.is_empty() => match items.last_mut() {
                Some(Shown::Text(last)) => last.push_str(text),
                _ => items.push(Shown::Text(text.clone())),
            },
            AssistantPart::Thinking(text) if !text.is_empty() => match items.last_mut() {
                Some(Shown::Thinking(last)) => last.push_str(text),
                _ => items.push(Shown::Thinking(text.clone())),
            },
            AssistantPart::ToolCall(call) => items.push(Shown::Call(call)),
            AssistantPart::Text(_) | AssistantPart::Thinking(_) => {}
        }
    }
    items
}

/// The texts of a reply, each with the [index](PartId::index) that it has as an item. For whoever adds
/// a [reply](Record::Replied) with [pictures](Pictures) to a session.
pub fn texts_of(reply: &AssistantMessage) -> impl Iterator<Item = (u32, String)> {
    let items = shown(reply).into_iter().zip(0..);
    items.filter_map(|(item, index)| match item {
        Shown::Text(text) => Some((index, text)),
        _ => None,
    })
}

pub(super) fn reply_items(
    request: RequestId,
    reply: &AssistantMessage,
    calls: &[ExecutionId],
    thinking: &Thinking,
    mut pictures: Pictures,
) -> Vec<Item> {
    let mut calls = calls.iter();
    let items = shown(reply).into_iter().zip(0..);
    items
        .filter_map(|(item, index)| {
            let id = PartId { request, index };
            Some(match item {
                Shown::Text(text) => {
                    let mut pictures = pictures.remove(&index).unwrap_or_default();
                    pictures.retain(|picture| text.is_char_boundary(picture.at));
                    Item::Text { id, text, pictures }
                }
                Shown::Thinking(text) => {
                    let thought = thinking.get(&index);
                    Item::Thinking {
                        id,
                        text,
                        started: thought.map(|thought| thought.started),
                        took: thought.map(Thought::took),
                    }
                }
                Shown::Call(call) => Item::Call(Call::planned(*calls.next()?, call)),
            })
        })
        .collect()
}

/// See [`Call::asked`].
pub(super) fn asked(details: &Value) -> Option<Box<Value>> {
    (!details.is_null()).then(|| Box::new(details.clone()))
}
