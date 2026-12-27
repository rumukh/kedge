//! The state that follows from the records, and from nothing else.
//!
//! A running agent and a restored one both get here through [`State::apply`], so they can't
//! come to different conclusions.

use std::{
    collections::{BTreeMap, HashMap},
    ops::Range,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    input::{Delivery, ModelChoice, Prompt},
    record::{CallEnd, CallEnded, Failure, FailureKind, NoteReason, Record, Stretch, TurnEnd},
};
use crate::{
    id::{ExecutionId, PromptId},
    message::{
        AssistantMessage, AssistantPart, Message, StopReason, ToolCall, ToolResult, Usage,
        UserMessage,
    },
    time::Timestamp,
    tool::ToolSpec,
};

/// The part of an agent's state that a new stretch carries over.
///
/// This is stored, so new fields need a default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Carried {
    pub(super) model: ModelChoice,
    #[serde(default)]
    pub(super) waiting: Vec<Prompt>,
    /// The waiting prompts stay where they are until the user sends one.
    #[serde(default)]
    pub(super) paused: bool,
    /// This one goes before all others.
    #[serde(default)]
    pub(super) next: Option<PromptId>,
    #[serde(default)]
    pub(super) turn: Option<RunningTurn>,
    /// The last turn, if it failed and nothing has started since.
    #[serde(default)]
    pub(super) failed: Option<FailedTurn>,
    #[serde(default)]
    pub(super) trouble: Trouble,
    #[serde(default)]
    pub(super) streak: Streak,
    /// How many replies in a row [ended too early](EndsEarly).
    #[serde(default)]
    pub(super) cut_off: u32,
    /// What each tool wants to remember.
    #[serde(default)]
    pub(super) tool_states: BTreeMap<String, Value>,
    /// What the running turn has used.
    #[serde(default)]
    pub(super) usage: Usage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct RunningTurn {
    pub id: PromptId,
    pub started: Timestamp,
    /// When the user wanted it to stop.
    #[serde(default)]
    pub stop: Option<Timestamp>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct FailedTurn {
    pub id: PromptId,
    pub started: Timestamp,
    pub failure: Failure,
    pub model: String,
    #[serde(default)]
    pub usage: Usage,
}

/// What has gone wrong since the last reply.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Trouble {
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub wait: Option<Wait>,
    /// How often the server said that the input is too long.
    #[serde(default)]
    pub too_long: u32,
    /// The next stretch has to do without everything the server may have disliked.
    #[serde(default)]
    pub repair: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Wait {
    pub since: Timestamp,
    pub until: Timestamp,
}

/// The same call again and again.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Streak {
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub calls: u32,
    /// How many of the last ones have failed.
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub hinted: bool,
}

/// A prompt that was accepted at some time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownPrompt {
    pub id: PromptId,
    /// See [`KnownPrompt::hash_of`].
    pub hash: u64,
    /// The user took it back before it started.
    pub removed: bool,
}

impl KnownPrompt {
    /// Tells a repeated prompt from a change that comes too late.
    pub fn hash_of(message: &UserMessage) -> u64 {
        let json = serde_json::to_string(message).unwrap_or_default();
        // FNV-1a. It's stored, so it can't be std's hasher, which may change.
        json.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct State {
    pub carried: Carried,
    pub stretch: Option<Head>,
    /// What the model gets, apart from the system prompt and the tools.
    pub history: Vec<Arc<Message>>,
    pub measured: Option<Measured>,
    /// What a model has refused and still gets.
    pub refused: Option<Refused>,
    /// The calls of the last reply, until all of them have ended.
    pub calls: Vec<PlannedCall>,
    pub known: HashMap<PromptId, KnownPrompt>,
}

/// The fixed part of the current stretch.
#[derive(Clone, Debug)]
pub(super) struct Head {
    pub system: Arc<str>,
    pub tools: Arc<[ToolSpec]>,
    /// How many messages it started with.
    pub messages: usize,
    /// See [`Stretch::summary_at`].
    pub summary: Option<usize>,
    /// The part of [`Trouble::too_long`] that it already takes into account.
    pub too_long: u32,
}

/// The size of a request, as the server counted it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Measured {
    pub input: u64,
    /// Including the reply.
    pub tokens: u64,
    /// How many messages of the history the request had.
    pub sent: usize,
    /// The same, including the reply.
    pub messages: usize,
}

/// Some models go on refusing everything as long as they get something that they have refused.
/// With others, the user can talk about it.
#[derive(Clone, Debug)]
pub(super) struct Refused {
    pub model: String,
    /// What was new to the model: everything after its last complete answer.
    pub messages: Range<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct PlannedCall {
    pub id: ExecutionId,
    pub call: ToolCall,
    pub phase: Phase,
}

#[derive(Clone, Debug)]
pub(super) enum Phase {
    Planned,
    /// Waits for the user.
    Asked {
        about: About,
        reason: String,
    },
    Approved {
        about: About,
    },
    Started {
        about: About,
        since: Timestamp,
        approved: bool,
    },
    Ended(CallEnded),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct About {
    pub title: String,
    pub read_only: bool,
}

impl Carried {
    pub(super) fn new(model: ModelChoice) -> Self {
        Self {
            model,
            waiting: Vec::new(),
            paused: false,
            next: None,
            turn: None,
            failed: None,
            trouble: Trouble::default(),
            streak: Streak::default(),
            cut_off: 0,
            tool_states: BTreeMap::new(),
            usage: Usage::default(),
        }
    }
}

impl State {
    pub fn new(model: ModelChoice, known: impl IntoIterator<Item = KnownPrompt>) -> Self {
        Self {
            carried: Carried::new(model),
            stretch: None,
            history: Vec::new(),
            measured: None,
            refused: None,
            calls: Vec::new(),
            known: known.into_iter().map(|known| (known.id, known)).collect(),
        }
    }

    pub fn apply(&mut self, at: Timestamp, record: &Record) {
        match record {
            Record::ModelChosen(model) => {
                if model.model != self.carried.model.model {
                    // What was wrong with the old one says nothing about the new one.
                    self.carried.trouble = Trouble::default();
                }
                self.carried.model = model.clone();
            }

            Record::PromptAccepted(prompt) => self.accept(prompt),
            Record::PromptRemoved { id } => {
                self.stop_waiting(*id);
                if let Some(known) = self.known.get_mut(id) {
                    known.removed = true;
                }
            }
            Record::PromptsOrdered { order } => {
                let place = |prompt: &Prompt| {
                    let place = order.iter().position(|id| *id == prompt.id);
                    place.unwrap_or(usize::MAX)
                };
                self.carried.waiting.sort_by_key(place);
            }

            Record::TurnStarted { turn, message, .. } => {
                self.stop_waiting(*turn);
                self.carried.paused = false;
                self.carried.turn = Some(RunningTurn {
                    id: *turn,
                    started: at,
                    stop: None,
                });
                self.carried.failed = None;
                self.carried.streak = Streak::default();
                self.carried.cut_off = 0;
                self.carried.usage = Usage::default();
                self.tell(Message::User(message.clone()));
            }
            Record::TurnResumed { turn } => self.resume(*turn, at),
            Record::StopWanted { .. } => {
                if let Some(turn) = &mut self.carried.turn {
                    turn.stop = Some(at);
                }
            }
            Record::TurnEnded { end, .. } => self.end_turn(end),

            Record::Noted {
                prompt,
                message,
                why,
            } => {
                if let Some(id) = prompt {
                    self.stop_waiting(*id);
                }
                if *why == NoteReason::Repeating {
                    self.carried.streak.hinted = true;
                }
                self.tell(Message::User(message.clone()));
            }
            Record::StretchStarted(stretch) => self.start_stretch(stretch),

            Record::Replied { reply, calls, .. } => self.take_reply(reply, calls),
            Record::CutShort { reply, .. } => {
                if has_content(reply) {
                    self.tell(Message::Assistant(reply.clone()));
                }
            }
            Record::RequestFailed {
                failure,
                retry_at,
                usage,
            } => {
                let trouble = &mut self.carried.trouble;
                trouble.failures += 1;
                trouble.wait = retry_at.map(|until| Wait { since: at, until });
                match failure.kind {
                    FailureKind::InputTooLong => trouble.too_long += 1,
                    // The same request would only be rejected again.
                    FailureKind::Rejected => trouble.repair = true,
                    _ => {}
                }
                self.carried.usage += usage.unwrap_or_default();
            }

            Record::ApprovalWanted {
                call,
                title,
                read_only,
                reason,
            } => self.set_phase(*call, |_| Phase::Asked {
                about: About {
                    title: title.clone(),
                    read_only: *read_only,
                },
                reason: reason.clone(),
            }),
            Record::Approved { call } => self.set_phase(*call, |phase| match phase {
                Phase::Asked { about, .. } => Phase::Approved { about },
                other => other,
            }),
            Record::CallStarted {
                call,
                title,
                read_only,
            } => self.set_phase(*call, |phase| Phase::Started {
                about: About {
                    title: title.clone(),
                    read_only: *read_only,
                },
                since: at,
                approved: matches!(phase, Phase::Approved { .. }),
            }),
            Record::CallEnded(ended) => {
                self.set_phase(ended.call, |_| Phase::Ended(ended.clone()));
                self.remember(ended);
                self.finish_calls();
            }
        }
    }

    fn accept(&mut self, prompt: &Prompt) {
        self.known.insert(
            prompt.id,
            KnownPrompt {
                id: prompt.id,
                hash: KnownPrompt::hash_of(&prompt.message),
                removed: false,
            },
        );
        let carried = &mut self.carried;
        match carried
            .waiting
            .iter_mut()
            .find(|waiting| waiting.id == prompt.id)
        {
            Some(waiting) => *waiting = prompt.clone(),
            None => carried.waiting.push(prompt.clone()),
        }
        // Whoever sends a prompt while the agent has stopped, or is about to, wants to go on with
        // this one.
        let stopping = match &carried.turn {
            Some(turn) => turn.stop.is_some(),
            None => carried.paused,
        };
        if prompt.delivery == Delivery::Note {
            // It may have been a prompt until now. A note doesn't start anything.
            carried.next.take_if(|next| *next == prompt.id);
        } else if stopping {
            carried.next = Some(prompt.id);
            if carried.turn.is_none() {
                carried.paused = false;
            }
        }
    }

    fn stop_waiting(&mut self, id: PromptId) {
        self.carried.waiting.retain(|prompt| prompt.id != id);
        if self.carried.next == Some(id) {
            self.carried.next = None;
        }
    }

    fn resume(&mut self, turn: PromptId, at: Timestamp) {
        let failed = self
            .carried
            .failed
            .take()
            .filter(|failed| failed.id == turn);
        self.carried.trouble = Trouble {
            // The same request would only be rejected again.
            repair: failed.as_ref().is_some_and(|failed| {
                failed.failure.kind == FailureKind::Rejected
                    && failed.model == self.carried.model.model
            }),
            ..Trouble::default()
        };
        self.carried.paused = false;
        self.carried.streak = Streak::default();
        self.carried.cut_off = 0;
        self.carried.usage = failed
            .as_ref()
            .map(|failed| failed.usage)
            .unwrap_or_default();
        self.carried.turn = Some(RunningTurn {
            id: turn,
            started: failed.map_or(at, |failed| failed.started),
            stop: None,
        });
    }

    fn end_turn(&mut self, end: &TurnEnd) {
        let carried = &mut self.carried;
        let turn = carried.turn.take();
        // Somebody else takes over in the middle, so what went wrong still matters.
        if *end != TurnEnd::Steered {
            carried.trouble = Trouble::default();
        }
        carried.paused =
            !matches!(end, TurnEnd::Completed | TurnEnd::Steered) && carried.next.is_none();
        carried.failed = match (end, turn) {
            (TurnEnd::Failed(failure), Some(turn)) => Some(FailedTurn {
                id: turn.id,
                started: turn.started,
                failure: failure.clone(),
                model: carried.model.model.clone(),
                usage: carried.usage,
            }),
            _ => None,
        };
    }

    fn start_stretch(&mut self, stretch: &Stretch) {
        self.carried = stretch.carried.clone();
        self.stretch = Some(Head {
            system: stretch.system.clone(),
            tools: stretch.tools.clone(),
            messages: stretch.history.len(),
            summary: stretch.summary_at.filter(|at| *at < stretch.history.len()),
            too_long: stretch.carried.trouble.too_long,
        });
        self.history = stretch.history.clone();
        self.measured = None;
        self.refused = None;
        self.calls.clear();
        if let Some(usage) = &stretch.summary {
            self.carried.usage += *usage;
        }
    }

    fn take_reply(&mut self, reply: &AssistantMessage, calls: &[ExecutionId]) {
        self.carried.trouble = Trouble::default();
        if let Some(head) = &mut self.stretch {
            head.too_long = 0;
        }
        let planned: Vec<PlannedCall> = tool_calls(reply)
            .zip(calls)
            .map(|(call, id)| PlannedCall {
                id: *id,
                call: call.clone(),
                phase: Phase::Planned,
            })
            .collect();
        self.carried.cut_off = match ends_early(reply) {
            Some(_) => self.carried.cut_off + 1,
            None => 0,
        };
        self.calls = planned;

        let sent = self.history.len();
        match &self.refused {
            _ if reply.stop == StopReason::Refusal => {
                let last = self.history.iter().rposition(|it| is_answer(it));
                self.refused = Some(Refused {
                    model: reply.model.clone(),
                    messages: last.map_or(0, |last| last + 1)..sent,
                });
            }
            // It has got it again and doesn't mind.
            Some(refused) if refused.model == reply.model => self.refused = None,
            _ => {}
        }
        let kept = has_content(reply);
        if kept {
            self.tell(Message::Assistant(reply.clone()));
        }
        let Some(usage) = &reply.usage else { return };
        self.carried.usage += *usage;
        // No request is empty, so zero means that the server doesn't know.
        if usage.input > 0 {
            self.measured = Some(Measured {
                input: usage.input,
                tokens: usage.input + if kept { usage.output } else { 0 },
                sent,
                messages: self.history.len(),
            });
        }
    }

    fn set_phase(&mut self, id: ExecutionId, change: impl FnOnce(Phase) -> Phase) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.id == id) {
            let phase = std::mem::replace(&mut call.phase, Phase::Planned);
            call.phase = change(phase);
        }
    }

    fn remember(&mut self, ended: &CallEnded) {
        let Some(state) = &ended.state else { return };
        if let Some(call) = self.calls.iter().find(|call| call.id == ended.call) {
            let tool = call.call.name.clone();
            self.carried.tool_states.insert(tool, state.clone());
        }
    }

    /// Once all calls have ended, the model gets their results in the order of the calls, not in
    /// the order in which they happened to end.
    fn finish_calls(&mut self) {
        let all_ended = self
            .calls
            .iter()
            .all(|call| matches!(call.phase, Phase::Ended(_)));
        if !all_ended {
            return;
        }
        for PlannedCall { call, phase, .. } in std::mem::take(&mut self.calls) {
            let Phase::Ended(ended) = phase else { continue };
            self.carried.streak.count(&call, &ended);
            self.tell(Message::ToolResult(ToolResult {
                call_id: call.id,
                parts: ended.parts,
                is_error: ended.is_error,
            }));
        }
    }

    fn tell(&mut self, message: Message) {
        self.history.push(Arc::new(message));
    }

    /// The next prompt that gets a turn of its own.
    pub fn next_prompt(&self) -> Option<&Prompt> {
        let carried = &self.carried;
        if carried.paused {
            return None;
        }
        let find = |delivery| carried.waiting.iter().find(move |p| p.delivery == delivery);
        carried
            .waiting
            .iter()
            .find(|prompt| Some(prompt.id) == carried.next)
            .or_else(|| find(Delivery::Steer))
            .or_else(|| find(Delivery::Queue))
    }

    pub fn next_steering(&self) -> Option<&Prompt> {
        let mut waiting = self.carried.waiting.iter();
        waiting.find(|prompt| prompt.delivery == Delivery::Steer)
    }

    /// Everything in here, to compare a running agent with a restored one.
    pub fn to_json(&self) -> Value {
        let mut known: Vec<_> = self.known.values().collect();
        known.sort_by_key(|known| known.id);
        serde_json::json!({
            "carried": self.carried,
            "stretch": self.stretch.as_ref().map(|head| serde_json::json!({
                "system": head.system,
                "tools": head.tools,
                "messages": head.messages,
                "summary": head.summary,
                "too_long": head.too_long,
            })),
            "history": self.history.iter().map(serde_json::to_string)
                .collect::<Result<Vec<_>, _>>().unwrap_or_default(),
            "measured": self.measured.map(|measured| format!("{measured:?}")),
            "refused": self.refused.as_ref().map(|refused| format!("{refused:?}")),
            "calls": self.calls.iter().map(|call| format!("{call:?}")).collect::<Vec<_>>(),
            "known": known.iter().map(|known| format!("{known:?}")).collect::<Vec<_>>(),
        })
    }
}

impl Streak {
    fn count(&mut self, call: &ToolCall, ended: &CallEnded) {
        if call.name != self.tool || call.arguments != self.arguments {
            *self = Self {
                tool: call.name.clone(),
                arguments: call.arguments.clone(),
                ..Self::default()
            };
        }
        self.calls += 1;
        match ended.end {
            CallEnd::Finished | CallEnd::NotRun if ended.is_error => self.failures += 1,
            CallEnd::Finished | CallEnd::NotRun => self.failures = 0,
            // These say nothing about the call itself.
            CallEnd::Cancelled
            | CallEnd::Unknown
            | CallEnd::Denied
            | CallEnd::Skipped
            | CallEnd::Unfinished => {}
        }
    }
}

pub(super) fn tool_calls(reply: &AssistantMessage) -> impl Iterator<Item = &ToolCall> {
    reply.parts.iter().filter_map(|part| match part {
        AssistantPart::ToolCall(call) => Some(call),
        _ => None,
    })
}

/// Why a model wasn't done yet when it stopped, although nothing follows from its reply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum EndsEarly {
    /// Cut off before a single call was complete.
    OutputLimit,
    /// It says that it stops for a call, but there's none. Claude does that now and then.
    NoCall,
    /// There's nothing in it. Claude does that now and then, mostly after tool results.
    Empty,
}

pub(super) fn ends_early(reply: &AssistantMessage) -> Option<EndsEarly> {
    let calls = tool_calls(reply).count();
    match &reply.stop {
        StopReason::Refusal => None,
        StopReason::OutputLimit => {
            // If it ends in the middle of a call, that one doesn't run.
            let ends_in_call = matches!(reply.parts.last(), Some(AssistantPart::ToolCall(_)));
            (calls <= usize::from(ends_in_call)).then_some(EndsEarly::OutputLimit)
        }
        _ if calls > 0 => None,
        StopReason::ToolCalls => Some(EndsEarly::NoCall),
        StopReason::Other(why) if matches!(&**why, "tool_use" | "tool_calls") => {
            Some(EndsEarly::NoCall)
        }
        _ => (!has_content(reply)).then_some(EndsEarly::Empty),
    }
}

/// [`AssistantMessage::stop`] if the user stopped the model while it was writing.
pub(super) const CUT_SHORT: &str = "stopped";

/// Whether this shows that a model has accepted everything before it.
fn is_answer(message: &Message) -> bool {
    match message {
        Message::Assistant(reply) => match &reply.stop {
            StopReason::Refusal => false,
            StopReason::Other(why) => why != CUT_SHORT,
            _ => true,
        },
        _ => false,
    }
}

/// A reply without text or calls means nothing to a model, and some servers reject it.
fn has_content(reply: &AssistantMessage) -> bool {
    reply.parts.iter().any(|part| match part {
        AssistantPart::Text(text) => !text.trim().is_empty(),
        AssistantPart::ToolCall(_) => true,
        AssistantPart::Thinking(_) => false,
    })
}
