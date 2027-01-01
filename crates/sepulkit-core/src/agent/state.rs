//! The state that follows from the records, and from nothing else.
//!
//! A running agent and a restored one both get here through [`State::apply`], so they can't
//! come to different conclusions.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Trust, bytes, context,
    ids::time_of,
    input::{Delivery, ModelChoice, Prompt},
    output::DoneCall,
    record::{
        CallEnd, CallEnded, Failure, FailureKind, NoteReason, Origin, Record, Saying, Stretch,
        StretchReason, TurnEnd,
    },
    turn::asked,
};
use crate::{
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, StopReason, ToolCall, ToolResult,
        Usage, UserMessage,
    },
    model::Asked,
    time::Timestamp,
    tool::{Background, ToolSpec},
};

/// The part of an agent's state that a new stretch carries over.
///
/// This is stored, so new fields need a default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Carried {
    pub(super) model: ModelChoice,
    #[serde(default)]
    pub(super) waiting: Vec<Prompt>,
    /// The user's own work was [broken off](Self::is_broken_off).
    #[serde(default)]
    pub(super) paused: bool,
    /// With this turn: they've stopped it, or it has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) paused_by: Option<PromptId>,
    /// The [work](Prompt::work) of others that has come to an end here before it was done. The last one came
    /// last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) others: Vec<Other>,
    /// The last turn was broken off, and this was its work. If the user says something else now, they take it
    /// over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) to_take_over: Option<PromptId>,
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
    /// How often this turn went on because of a note when it was about to complete.
    #[serde(default)]
    pub(super) reminders: u32,
    /// See [`State::unseen_since`]. Only there while a stretch starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) since: Option<Timestamp>,
    /// The last request to each [family](context::family) of models.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) counted: BTreeMap<String, Counted>,
    /// The same for requests that had too many bytes: how many, for the smallest one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) refused_bytes: BTreeMap<String, u64>,
    /// When the last request was sent that a model has answered. From then on, its server had the
    /// conversation in its cache. `None` if there was none yet, if a stretch has made it small since
    /// then, or if an earlier version has saved this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) asked: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Keeping::is_new")]
    pub(super) keeping: Keeping,
    /// Whether an agent or an automation has started this conversation, and the user has never written in it.
    /// They hardly ever come back to one of those. `None` if nobody has written anything yet, or if it's from an
    /// earlier version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) is_delegated: Option<bool>,
    /// The one that was started first comes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) background: Vec<InBackground>,
}

/// Something that goes on although its call has returned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InBackground {
    pub call: ExecutionId,
    pub kind: Background,
    /// The title of the call.
    #[serde(default)]
    pub title: String,
    /// When the call has started.
    pub since: Timestamp,
    /// In which turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<PromptId>,
    /// See [`Prompt::work`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<PromptId>,
    /// What the tool has said about it when its call returned, for the user interface.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
    /// The rights with which it was set going, see [`Prompt::by`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<GrantId>,
    /// The one of these whose owner has only approved the call. What the agent does with its result is
    /// the work of somebody else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<GrantId>,
    /// It has done hardly anything for a long time, or it goes on for much too long, and the agent was
    /// told. Nobody waits for it any more, but its end still wakes the agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_silent: bool,
}

impl InBackground {
    /// The right of whoever has started its turn. The one that this wakes the agent for has the same, and so
    /// has whatever the command itself wants.
    pub fn right_of_turn(&self) -> Option<GrantId> {
        let mut all = self.by.iter().copied();
        all.find(|by| Some(*by) != self.approved_by)
    }
}

/// What's left of a [work](Prompt::work) in the background, see [`Agent::left_by`](super::Agent::left_by).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    Nothing,
    /// Only tasks that do nothing. Nobody waits for them any more, but their ends still wake the agent.
    Silent,
    /// The agent waits for a task, or hasn't heard of its end yet.
    Awaited,
}

/// How often the conversation was [kept](super::keep) in the server's cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Keeping {
    /// The request that was sent once more. Earlier versions didn't save it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<RequestId>,
    /// How often. It doesn't go on after one that has failed or found nothing, so that counts like all of them.
    #[serde(default)]
    pub times: u32,
    /// The last time, as long as nobody knows what has come of it. If the host has died since then, nobody ever
    /// will.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<RequestId>,
    /// The server doesn't take such a request. So this session doesn't try it again.
    #[serde(default)]
    pub is_over: bool,
}

impl Keeping {
    fn is_new(&self) -> bool {
        *self == Self::default()
    }

    /// Whatever comes now is about this request.
    fn turn_to(&mut self, again: RequestId) {
        if self.again != Some(again) {
            *self = Self {
                again: Some(again),
                is_over: self.is_over,
                ..Self::default()
            };
        }
    }
}

/// The size of a request in tokens: as its server has counted it, and as we have estimated it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Counted {
    pub tokens: u64,
    pub estimate: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct RunningTurn {
    pub id: PromptId,
    pub started: Timestamp,
    /// When the user wanted it to stop.
    #[serde(default)]
    pub stop: Option<Timestamp>,
    /// See [`Record::StopWanted`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goes_on: bool,
    /// The same, and the user hadn't stopped it before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_taken_back: bool,
    /// See [`Prompt::work`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<PromptId>,
    /// With which rights somebody has started or resumed it, or has said in it what to do instead of
    /// a call, see [`Prompt::by`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by: Vec<GrantId>,
    /// Prompts that had been waiting for longer when it began, although they steer. They were about something
    /// else, so it doesn't have to make way for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<PromptId>,
    /// What other agents have asked for since the user has stopped it. That can take a moment, and these come
    /// after it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub later: Vec<PromptId>,
    /// What the user has said since then. As long as one of these is there, it's clear how it goes on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<PromptId>,
}

impl RunningTurn {
    /// Whether the user has stopped the agent, and not only somebody this turn.
    pub fn is_stopped(&self) -> bool {
        self.stop.is_some() && !self.goes_on
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct FailedTurn {
    pub id: PromptId,
    pub started: Timestamp,
    pub failure: Failure,
    pub model: String,
    #[serde(default)]
    pub usage: Usage,
    /// See [`Prompt::work`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<PromptId>,
    /// See [`RunningTurn::older`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub older: Vec<PromptId>,
}

/// A work that isn't the user's, and why its last turn wasn't its end.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Other {
    work: PromptId,
    why: Why,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Why {
    /// It has failed or was refused, so it can go on.
    Failed,
    /// They have gone on with what it has left, so whatever still comes for it is theirs, too.
    TakenOver,
    /// The user has stopped it. Only they can go on with what it has left.
    // Also stands for anything a newer version may add, so it has to come last. Nothing starts by itself then.
    #[serde(other)]
    Stopped,
}

/// So many works of others are remembered. If one of them comes back after that, it begins as if nothing had
/// happened.
const MOST_OTHERS: usize = 20;

impl Carried {
    /// Whether nothing of this work starts by itself, neither a waiting prompt nor the end of a task: its
    /// last turn was stopped, has failed or was refused. That lasts until somebody goes on with it, and has
    /// nothing to do with all others.
    pub(super) fn is_broken_off(&self, work: Option<PromptId>) -> bool {
        match work {
            None => self.paused,
            Some(work) => matches!(self.why(work), Some(Why::Failed | Why::Stopped)),
        }
    }

    /// Whether the user has stopped it, and hasn't said yet how it goes on.
    pub(super) fn was_stopped(&self, work: PromptId) -> bool {
        self.why(work) == Some(Why::Stopped)
    }

    fn why(&self, work: PromptId) -> Option<Why> {
        let found = self.others.iter().find(|it| it.work == work);
        found.map(|it| it.why)
    }

    fn remember(&mut self, work: PromptId, why: Why) {
        self.others.retain(|it| it.work != work);
        self.others.push(Other { work, why });
        while self.others.len() > MOST_OTHERS {
            let is_left = |it: &Other| {
                let mut tasks = self.background.iter().map(|it| it.work);
                let mut waiting = self.waiting.iter().map(|it| it.work);
                let work = Some(it.work);
                tasks.any(|it| it == work) || waiting.any(|it| it == work)
            };
            let Some(oldest) = self.others.iter().position(|it| !is_left(it)) else {
                break;
            };
            self.others.remove(oldest);
        }
    }

    fn pause_with(&mut self, turn: Option<&RunningTurn>) {
        self.paused = true;
        self.paused_by = turn.map(|turn| turn.id);
    }

    fn go_on_with(&mut self, work: Option<PromptId>) {
        match work {
            None => (self.paused, self.paused_by) = (false, None),
            Some(work) => self.others.retain(|it| it.work != work),
        }
    }

    /// The user has stopped `turn` of this work, or their own has failed, and another agent wants something `new`.
    /// So that starts, but nothing comes back with it: whatever else was left becomes a work of its own that the
    /// user has stopped.
    fn set_aside(&mut self, turn: PromptId, work: Option<PromptId>, new: &[PromptId]) {
        let tasks = self.background.iter_mut().map(|it| &mut it.work);
        let waiting = self.waiting.iter_mut().filter(|it| !new.contains(&it.id));
        let all = tasks.chain(waiting.map(|it| &mut it.work));
        all.filter(|it| **it == work)
            .for_each(|it| *it = Some(turn));
        self.remember(turn, Why::Stopped);
        self.go_on_with(work);
    }

    /// The user goes on here in its place, so from now on, everything is theirs that it has left.
    fn hand_over(&mut self, work: PromptId) {
        let tasks = self.background.iter_mut().map(|it| &mut it.work);
        let waiting = self.waiting.iter_mut().map(|it| &mut it.work);
        let left = tasks.chain(waiting).filter(|it| **it == Some(work));
        left.for_each(|it| *it = None);
        self.remember(work, Why::TakenOver);
    }

    /// The user says how it goes on here. That's also about everything that they've stopped, and about what
    /// has failed right before this, unless that goes on by itself. Returns whether there was any of that.
    fn take_over(&mut self) -> bool {
        let is_outage = |failed: &FailedTurn| failed.failure.kind.is_outage();
        let waits = self.failed.as_ref().is_some_and(is_outage);
        let last = self.to_take_over.take().filter(|_| !waits);
        let stopped = self.others.iter().filter(|it| it.why == Why::Stopped);
        let theirs: Vec<PromptId> = stopped.map(|it| it.work).chain(last).collect();
        theirs.iter().for_each(|work| self.hand_over(*work));
        !theirs.is_empty()
    }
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
    /// How large it was the first time, in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<u64>,
    /// How often it said that the request has too many bytes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub too_large: u32,
    /// The next stretch has to do without everything the server may have disliked.
    #[serde(default)]
    pub repair: bool,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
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
    /// Which messages of it are results of calls that the user didn't allow. They may have said why,
    /// and that counts as much as a prompt, see [`said`](super::said).
    pub against: Vec<usize>,
    /// Where the user's words in it come from, in their order. Those in a stretch of an earlier version are
    /// missing.
    pub sayings: Vec<Saying>,
    pub measured: Option<Measured>,
    /// Who was asked in this stretch, see [`ModelRequest::asked`]. There's also an entry if nothing
    /// has changed, but not in stretches of earlier versions before their next request.
    ///
    /// [`ModelRequest::asked`]: crate::model::ModelRequest::asked
    pub whom: Vec<Asked>,
    /// How many messages of the history were in a request that `whom` knows about, or are the reply.
    pub seen: usize,
    pub answered: Option<Answered>,
    /// What a model has refused and still gets, see [`State::refused`].
    refused: Option<Refused>,
    /// The calls of the last reply, until all of them have ended.
    pub calls: Vec<PlannedCall>,
    pub fresh: Fresh,
    pub known: HashMap<PromptId, KnownPrompt>,
}

/// What has happened since the last reply, for others who may have something to say about it.
#[derive(Clone, Debug, Default)]
pub(super) struct Fresh {
    /// They were asked, so the agent can go on.
    pub consulted: bool,
    pub prompt: Option<UserMessage>,
    pub calls: Vec<DoneCall>,
    /// The model has said its last word. Only somebody else can make it go on.
    pub is_ending: bool,
}

/// The fixed part of the current stretch.
#[derive(Clone, Debug)]
pub(super) struct Head {
    /// When the model's memory began. That may have been in an earlier one, see
    /// [`State::unseen_since`].
    pub since: Timestamp,
    /// When this one has started.
    pub began: Timestamp,
    pub system: Arc<str>,
    /// Empty if an earlier version has started it.
    pub trust: Trust,
    pub tools: Arc<[ToolSpec]>,
    /// How many messages it started with.
    pub messages: usize,
    /// See [`Stretch::summary_at`].
    pub summary: Option<usize>,
    /// The part of [`Trouble::too_long`] that it already takes into account.
    pub too_long: u32,
    /// The model for which it was made. `None` if nobody has looked whether it takes that much.
    pub made_for: Option<ModelChoice>,
    /// See [`CallEnded::instructions`].
    pub instructions: BTreeSet<String>,
    /// See [`Stretch::short_cache`].
    pub short_cache: bool,
}

/// The size of a request, as the server counted it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Measured {
    /// Others count in another way, and don't have the request in their cache.
    pub model: String,
    pub input: u64,
    /// Including the reply.
    pub tokens: u64,
    /// How many messages of the history the request had.
    pub sent: usize,
    /// The same, including the reply.
    pub messages: usize,
}

/// The last request that a model has answered. Its server has all of it in its cache.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Answered {
    /// How many messages of the history it had.
    pub messages: usize,
    /// How many entries of [`State::whom`] there were. The last one is this request.
    pub asked: usize,
    pub request: RequestId,
}

/// Some models go on refusing everything as long as they get something that they have refused.
/// With others, the user can talk about it.
#[derive(Clone, Debug)]
pub(super) struct Refused {
    pub model: String,
    /// What was new to the model, see [`State::new_part`].
    pub messages: Range<usize>,
}

#[derive(Clone, Debug)]
pub(super) struct PlannedCall {
    pub id: ExecutionId,
    pub call: ToolCall,
    /// See [`Call::asked`](super::Call::asked).
    pub asked: Option<Box<Value>>,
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
        /// What the user was asked.
        reason: String,
        /// See [`Prompt::by`].
        by: Option<GrantId>,
    },
    Started {
        about: About,
        since: Timestamp,
        approved: bool,
        /// The same as in `Approved`.
        by: Option<GrantId>,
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
            paused_by: None,
            others: Vec::new(),
            to_take_over: None,
            next: None,
            turn: None,
            failed: None,
            trouble: Trouble::default(),
            streak: Streak::default(),
            cut_off: 0,
            tool_states: BTreeMap::new(),
            usage: Usage::default(),
            reminders: 0,
            since: None,
            counted: BTreeMap::new(),
            refused_bytes: BTreeMap::new(),
            asked: None,
            keeping: Keeping::default(),
            is_delegated: None,
            background: Vec::new(),
        }
    }
}

impl State {
    pub fn new(model: ModelChoice, known: impl IntoIterator<Item = KnownPrompt>) -> Self {
        Self {
            carried: Carried::new(model),
            stretch: None,
            history: Vec::new(),
            against: Vec::new(),
            sayings: Vec::new(),
            measured: None,
            whom: Vec::new(),
            seen: 0,
            answered: None,
            refused: None,
            calls: Vec::new(),
            fresh: Fresh::default(),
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

            Record::TurnStarted {
                turn,
                message,
                work,
                ..
            } => {
                let waiting = &self.carried.waiting;
                let prompt = waiting.iter().find(|prompt| prompt.id == *turn);
                let by = prompt.and_then(|prompt| prompt.by);
                let older = waiting.iter().take_while(|prompt| prompt.id != *turn);
                let older = older.filter(|prompt| prompt.delivery == Delivery::Steer);
                let older = older.map(|prompt| prompt.id).collect();
                self.stop_waiting(*turn);
                self.carried.go_on_with(*work);
                self.carried.to_take_over = None;
                self.carried.turn = Some(RunningTurn {
                    id: *turn,
                    started: at,
                    stop: None,
                    goes_on: false,
                    is_taken_back: false,
                    work: *work,
                    by: by.into_iter().collect(),
                    older,
                    later: Vec::new(),
                    answers: Vec::new(),
                });
                self.carried.failed = None;
                self.carried.streak = Streak::default();
                self.carried.cut_off = 0;
                self.carried.usage = Usage::default();
                self.carried.reminders = 0;
                // What Sepulkit says itself isn't a prompt for others.
                let is_prompt = message.author != Author::Sepulkit;
                self.fresh = Fresh {
                    prompt: is_prompt.then(|| message.clone()),
                    calls: std::mem::take(&mut self.fresh.calls),
                    ..Fresh::default()
                };
                if message.author == Author::User {
                    self.hear(*turn, at);
                }
                self.tell(Message::User(message.clone()));
            }
            Record::TurnResumed { turn, by } => self.resume(*turn, *by, at),
            Record::StopWanted { goes_on, .. } => {
                if let Some(turn) = &mut self.carried.turn {
                    turn.is_taken_back |= *goes_on && turn.stop.is_none();
                    turn.stop.get_or_insert(at);
                    turn.goes_on = *goes_on;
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
                if *why == NoteReason::LastThought {
                    lose_originals(&mut self.history);
                }
                // Whatever it's about, the model gets it, so it goes on.
                let is_advice = matches!(why, NoteReason::Advice | NoteReason::News);
                if std::mem::take(&mut self.fresh.is_ending) && is_advice {
                    self.carried.reminders += 1;
                }
                self.tell(Message::User(message.clone()));
            }
            Record::Consulted => {
                self.fresh = Fresh {
                    consulted: true,
                    is_ending: self.fresh.is_ending,
                    ..Fresh::default()
                };
            }
            Record::StretchStarted(stretch) => self.start_stretch(at, stretch),

            Record::Asked { model, effort } => {
                self.whom.push(Asked {
                    from: if self.whom.is_empty() { 0 } else { self.seen },
                    model: model.clone(),
                    effort: effort.clone(),
                });
                self.seen = self.history.len();
            }
            Record::Replied {
                request,
                reply,
                calls,
                ..
            } => {
                self.take_answer(*request, at);
                self.take_reply(reply, calls);
                self.seen = self.history.len();
            }
            Record::CutShort { request, reply, .. } => {
                self.take_answer(*request, at);
                if has_content(reply) {
                    self.tell(Message::Assistant(reply.clone()));
                }
                self.seen = self.history.len();
            }
            Record::Refreshing { request, again } => self.begin_refresh(*request, *again),
            Record::Refreshed {
                request,
                turn,
                usage,
                failure,
            } => {
                self.take_refresh(*request, at, usage.as_ref(), *failure);
                if let (Some(turn), Some(usage)) = (turn, usage) {
                    self.spend(Some(*turn), *usage);
                }
            }
            Record::Spent { usage, turn, .. } => self.spend(*turn, *usage),
            Record::Changed(_) => {}
            Record::RequestFailed {
                failure,
                retry_at,
                usage,
                bytes,
                without_files,
                of_another: false,
            } => {
                let size = context::size(self);
                let may_mind_way = self.may_mind_way();
                let has_content = bytes::has_content(self);
                let refuses_again = self.refused().is_some();
                let trouble = &mut self.carried.trouble;
                trouble.failures += 1;
                trouble.wait = retry_at.map(|until| Wait { since: at, until });
                match failure.kind {
                    FailureKind::TooManyBytes if has_content => {
                        trouble.too_large += 1;
                        // Later ones say less: they only fail because of the first.
                        if let (1, Some(bytes)) = (trouble.too_large, *bytes) {
                            let model = self.whom.last().map(|asked| &*asked.model);
                            let model = model.unwrap_or(&self.carried.model.model);
                            let family = context::family(model).to_owned();
                            let known = self.carried.refused_bytes.entry(family).or_insert(bytes);
                            *known = bytes.min(*known);
                        }
                    }
                    // If there's nothing but text, that's too long.
                    FailureKind::InputTooLong | FailureKind::TooManyBytes => {
                        trouble.too_long += 1;
                        trouble.rejected.get_or_insert(size);
                    }
                    FailureKind::Rejected if *without_files => self.lose_new_files(),
                    // It may only be about what the model has thought last.
                    FailureKind::Rejected if may_mind_way => lose_originals(&mut self.history),
                    FailureKind::Rejected if refuses_again => trouble.repair = true,
                    _ => {}
                }
                self.carried.usage += usage.unwrap_or_default();
            }
            Record::RequestFailed { .. } => {}

            Record::ApprovalWanted {
                call,
                title,
                read_only,
                reason,
                details,
            } => {
                let planned = self.calls.iter_mut().find(|planned| planned.id == *call);
                if let Some(planned) = planned {
                    planned.asked = asked(details);
                }
                self.set_phase(*call, |_| Phase::Asked {
                    about: About {
                        title: title.clone(),
                        read_only: *read_only,
                    },
                    reason: reason.clone(),
                });
            }
            Record::Approved { call, by } => self.set_phase(*call, |phase| match phase {
                Phase::Asked { about, reason } => Phase::Approved {
                    about,
                    reason,
                    by: *by,
                },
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
                by: match phase {
                    Phase::Approved { by, .. } => by,
                    _ => None,
                },
            }),
            Record::CallEnded(ended) => {
                if let (Some(turn), Some(by)) = (&mut self.carried.turn, ended.by)
                    && !turn.by.contains(&by)
                {
                    turn.by.push(by);
                }
                if let Some(head) = &mut self.stretch {
                    let known = ended.instructions.iter().cloned();
                    head.instructions.extend(known);
                }
                self.leave_in_background(ended);
                self.set_phase(ended.call, |_| Phase::Ended(ended.clone()));
                self.remember(ended);
                self.note_done(ended);
                self.finish_calls(at);
            }
            Record::BackgroundEnded { call, .. } => {
                self.carried.background.retain(|it| it.call != *call);
            }
        }
    }

    fn accept(&mut self, prompt: &Prompt) {
        if !prompt.delivery.is_note() {
            let is_new = self.stretch.is_none() && self.history.is_empty();
            let was_delegated = self.carried.is_delegated.unwrap_or(is_new);
            self.carried.is_delegated = Some(was_delegated && !prompt.is_from_user());
        }
        self.known.insert(
            prompt.id,
            KnownPrompt {
                id: prompt.id,
                hash: KnownPrompt::hash_of(&prompt.message),
                removed: false,
            },
        );
        let carried = &mut self.carried;
        let mut prompt = prompt.clone();
        let why = prompt.work.and_then(|work| carried.why(work));
        let is_stopped = why == Some(Why::Stopped);
        let is_note = prompt.delivery.is_note();
        let stopping = carried.turn.as_ref().filter(|turn| turn.is_stopped());
        let is_stopping = stopping.is_some();
        let ends = stopping.is_some_and(|turn| turn.work == prompt.work);
        if why == Some(Why::TakenOver) || (is_stopped || ends) && !prompt.from_agent && !is_note {
            prompt.work = None;
        }
        if let Some(turn) = &mut carried.turn {
            turn.older.retain(|older| *older != prompt.id);
        }
        let mut waiting = carried.waiting.iter_mut();
        let known = waiting.find(|waiting| waiting.id == prompt.id);
        let was_waiting = known.is_some();
        match known {
            Some(waiting) => *waiting = prompt.clone(),
            None => carried.waiting.push(prompt.clone()),
        }
        let mut background = carried.background.iter_mut();
        if let Some(silent) = background.find(|it| Some(it.call) == prompt.silent) {
            silent.is_silent = true;
        }
        if let Some(turn) = carried.turn.as_mut().filter(|turn| turn.is_stopped()) {
            let is_new = prompt.from_agent && turn.work == prompt.work;
            let since_stop = match prompt.is_from_user() && !is_note {
                true => Some(&mut turn.answers),
                false => is_new.then_some(&mut turn.later),
            };
            if let Some(all) = since_stop.filter(|all| !all.contains(&prompt.id)) {
                all.push(prompt.id);
            }
        }
        if let Some(turn) = carried.paused_by
            && prompt.from_agent
            && prompt.work.is_none()
        {
            carried.set_aside(turn, None, &[prompt.id]);
        }
        if is_note {
            // It may have been a prompt until now. A note doesn't start anything.
            self.comes_no_more(prompt.id);
            let carried = &mut self.carried;
            // The end of a task says nothing about that. But whatever else wakes the agent is there to
            // let this work go on. The user's own only does so if somebody says something.
            let is_about_task = prompt.ended.is_some() || prompt.silent.is_some();
            let goes_on = prompt.delivery == Delivery::Wake && !is_about_task;
            if goes_on && prompt.work.is_some() {
                carried.go_on_with(prompt.work);
            }
            return;
        }
        if is_stopped && prompt.from_agent {
            return;
        }
        // Whoever sends a prompt while the agent has stopped wants to go on with this one, and so does the user
        // while it's about to.
        let mut comes_first =
            carried.is_broken_off(prompt.work) || is_stopping && prompt.is_from_user();
        carried.go_on_with(prompt.work);
        if prompt.is_from_user() {
            comes_first |= carried.take_over();
        }
        // But what the user has said about that comes before all others. If they say more, that comes in its
        // order. Only what had waited already gets before it, if they send or change that now.
        let stopping = self.carried.turn.as_ref().filter(|turn| turn.is_stopped());
        let counts = |next: &Prompt| {
            // If it's about what they're just stopping, it only counts if they've said it since then.
            let is_older = stopping
                .is_some_and(|turn| turn.work == next.work && !turn.answers.contains(&next.id));
            next.is_from_user() && !is_older
        };
        let is_users = self.next().is_some_and(counts);
        if comes_first && (!is_users || was_waiting && prompt.is_from_user()) {
            self.carried.next = Some(prompt.id);
        }
    }

    /// Whether the user has said how it goes on since they've stopped the turn.
    pub fn is_answered(&self) -> bool {
        self.first_answer().is_some()
    }

    /// The first thing that they've said about that, unless they've taken it back.
    fn first_answer(&self) -> Option<PromptId> {
        let mut answers = self.carried.turn.as_ref()?.answers.iter();
        let is_there = |id: &&PromptId| {
            let mut waiting = self.carried.waiting.iter();
            waiting.any(|it| it.id == **id && it.is_from_user() && !it.delivery.is_note())
        };
        answers.find(is_there).copied()
    }

    fn stop_waiting(&mut self, id: PromptId) {
        self.carried.waiting.retain(|prompt| prompt.id != id);
        self.comes_no_more(id);
    }

    /// If this would have come first, whatever else the user has said since the stop does so instead.
    fn comes_no_more(&mut self, id: PromptId) {
        if self.carried.next == Some(id) {
            self.carried.next = self.first_answer();
        }
    }

    fn resume(&mut self, turn: PromptId, by: Option<GrantId>, at: Timestamp) {
        self.fresh = Fresh::default();
        let failed = self
            .carried
            .failed
            .take()
            .filter(|failed| failed.id == turn);
        self.carried.trouble = Trouble {
            // The same request would only be rejected again. But if the user had used up their allowance, for
            // example, nothing was wrong with it.
            repair: failed.as_ref().is_some_and(|failed| {
                failed.failure.kind == FailureKind::Rejected
                    && failed.model == self.carried.model.model
            }),
            ..Trouble::default()
        };
        let work = failed.as_ref().and_then(|failed| failed.work);
        let work = work.filter(|work| self.carried.why(*work) != Some(Why::TakenOver));
        if self.carried.was_stopped(turn) {
            // What it had left was set aside in the meantime.
            self.carried.hand_over(turn);
        }
        self.carried.go_on_with(work);
        self.carried.to_take_over = None;
        self.carried.streak = Streak::default();
        self.carried.cut_off = 0;
        self.carried.usage = failed
            .as_ref()
            .map(|failed| failed.usage)
            .unwrap_or_default();
        self.carried.turn = Some(RunningTurn {
            id: turn,
            started: failed.as_ref().map_or(at, |failed| failed.started),
            stop: None,
            goes_on: false,
            is_taken_back: false,
            work,
            by: by.into_iter().collect(),
            older: failed.map(|failed| failed.older).unwrap_or_default(),
            later: Vec::new(),
            answers: Vec::new(),
        });
    }

    fn end_turn(&mut self, end: &TurnEnd) {
        let steers = self.next_steering().map(|prompt| prompt.work);
        let is_answered = self.is_answered();
        let carried = &mut self.carried;
        let turn = carried.turn.take();
        // The next one takes over in the middle, so what went wrong still matters, and nobody has
        // heard of the last calls yet.
        if *end != TurnEnd::Steered {
            carried.trouble = Trouble::default();
            self.fresh = Fresh::default();
        }
        let work = turn.as_ref().and_then(|turn| turn.work);
        match end {
            TurnEnd::Completed => {}
            // Whoever steers for the same work doesn't take over.
            TurnEnd::Steered => {
                let work = work.filter(|_| steers != Some(work));
                work.into_iter().for_each(|work| carried.hand_over(work));
            }
            TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished => match work {
                Some(work) if is_answered => carried.hand_over(work),
                None if is_answered || turn.as_ref().is_some_and(|turn| turn.goes_on) => {}
                Some(work) if self.known.contains_key(&work) => {
                    carried.remember(work, Why::Stopped);
                }
                // It was only here because another agent had asked for it, and that one can ask for something new.
                Some(_) => {
                    if let Some(turn) = turn.as_ref().filter(|turn| turn.is_stopped()) {
                        carried.set_aside(turn.id, work, &turn.later);
                    }
                    carried.to_take_over = work;
                }
                None => {
                    carried.pause_with(turn.as_ref());
                    if let Some(turn) = turn.as_ref().filter(|turn| !turn.later.is_empty()) {
                        carried.set_aside(turn.id, None, &turn.later);
                    }
                }
            },
            TurnEnd::Refused | TurnEnd::Failed(_) => {
                match work {
                    Some(work) => carried.remember(work, Why::Failed),
                    None => carried.pause_with(turn.as_ref()),
                }
                carried.to_take_over = work;
            }
        }
        carried.failed = match (end, turn) {
            (TurnEnd::Failed(failure), Some(turn)) => Some(FailedTurn {
                id: turn.id,
                started: turn.started,
                failure: failure.clone(),
                model: carried.model.model.clone(),
                usage: carried.usage,
                work,
                older: turn.older,
            }),
            _ => None,
        };
        // Whoever has written it didn't know of this. So it waits like all others of its work.
        let is_held = |next: &Prompt| self.carried.is_broken_off(next.work);
        if self.next().is_some_and(is_held) {
            self.carried.next = None;
        }
    }

    /// When the model's memory began, if others were asked since then and the model hasn't said
    /// anything yet. What it hasn't seen is never left out, so it still gets all they've told it.
    pub fn unseen_since(&self) -> Option<Timestamp> {
        let head = self.stretch.as_ref().filter(|_| self.fresh.consulted)?;
        let is_reply = |message: &Arc<Message>| matches!(&**message, Message::Assistant(_));
        let has_replied = self.history[head.messages..].iter().any(is_reply);
        (!has_replied).then_some(head.since)
    }

    fn start_stretch(&mut self, at: Timestamp, stretch: &Stretch) {
        self.carried = stretch.carried.clone();
        // That was about the last one.
        self.carried.keeping = Keeping {
            is_over: self.carried.keeping.is_over,
            ..Keeping::default()
        };
        let since = self.carried.since.take();
        // The model may have forgotten what others have told it, so they're asked again.
        self.fresh = Fresh {
            consulted: since.is_some(),
            ..Fresh::default()
        };
        self.stretch = Some(Head {
            since: since.unwrap_or(at),
            began: at,
            system: stretch.system.clone(),
            trust: stretch.trust.clone(),
            tools: stretch.tools.clone(),
            messages: stretch.history.len(),
            summary: stretch.summary_at.filter(|at| *at < stretch.history.len()),
            too_long: stretch.carried.trouble.too_long,
            made_for: match stretch.why {
                StretchReason::First | StretchReason::Repair => None,
                _ => Some(stretch.carried.model.clone()),
            },
            instructions: BTreeSet::new(),
            short_cache: stretch.short_cache,
        });
        self.history = stretch.history.clone();
        self.against = stretch.against.clone();
        self.sayings = stretch.sayings.clone();
        self.whom.clear();
        self.seen = 0;
        self.answered = None;
        self.measured = None;
        self.refused = None;
        self.calls.clear();
        if let Some(usage) = &stretch.summary {
            self.carried.usage += *usage;
        }
    }

    /// Something has cost this besides the requests of the turn. `None` is the running one, or else the last.
    fn spend(&mut self, turn: Option<PromptId>, usage: Usage) {
        let running = self.carried.turn.as_ref().map(|turn| turn.id);
        if turn.is_none() || turn == running {
            self.carried.usage += usage;
        }
        // If it goes on, it does so with this.
        let failed = self.carried.failed.as_mut();
        if let Some(failed) = failed.filter(|failed| turn.is_none_or(|turn| turn == failed.id)) {
            failed.usage += usage;
        }
    }

    /// A model has said something to this request, which has ended now.
    fn take_answer(&mut self, request: RequestId, now: Timestamp) {
        // While it was still talking, this may have been sent once more.
        let sent = sent_at(request, now);
        let last = self
            .carried
            .asked
            .filter(|_| self.carried.keeping.again == Some(request));
        self.carried.asked = Some(last.map_or(sent, |last| last.max(sent)));
        self.carried.keeping.turn_to(request);
        self.answered = Some(Answered {
            messages: self.history.len(),
            asked: self.whom.len(),
            request,
        });
    }

    /// A request goes out once more, and this is what it's called then.
    fn begin_refresh(&mut self, request: RequestId, again: RequestId) {
        let keeping = &mut self.carried.keeping;
        keeping.turn_to(again);
        keeping.times = keeping.times.saturating_add(1);
        keeping.open = Some(request);
    }

    fn take_refresh(
        &mut self,
        request: RequestId,
        now: Timestamp,
        usage: Option<&Usage>,
        failure: Option<FailureKind>,
    ) {
        let keeping = &mut self.carried.keeping;
        // Otherwise, it's about an earlier request.
        let is_last = keeping.open.take_if(|open| *open == request).is_some();
        let has_found_it = |usage: &Usage| usage.cache_read >= usage.input / 10 * 9;
        if is_last && !usage.is_some_and(has_found_it) {
            // Something is different from what we think. Better not pay for that again.
            keeping.times = u32::MAX;
        }
        keeping.is_over |= failure == Some(FailureKind::Rejected);
        // If nothing was answered yet, a fresh stretch may have started since then, and no server knows that one.
        if usage.is_some() && (is_last || self.carried.asked.is_some()) {
            self.carried.asked = self.carried.asked.max(Some(sent_at(request, now)));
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
                asked: None,
                phase: Phase::Planned,
            })
            .collect();
        self.carried.cut_off = match ends_early(reply) {
            Some(_) => self.carried.cut_off + 1,
            None => 0,
        };
        self.fresh = Fresh {
            is_ending: planned.is_empty() && says_last_word(reply, self.carried.cut_off),
            ..Fresh::default()
        };
        self.calls = planned;

        let sent = self.history.len();
        let is_made_way = reply.stop.is_made_way();
        let is_refusal = reply.stop == StopReason::Refusal;
        match &self.refused {
            // It has still got what it had refused before, so that's probably the reason.
            Some(refused) if is_refusal && refused.model == reply.model => {}
            _ if is_refusal => {
                self.refused = Some(Refused {
                    model: reply.model.clone(),
                    messages: self.new_part(),
                });
            }
            // Nobody knows how that one would have ended.
            _ if is_made_way => {}
            // It has got it again and doesn't mind.
            Some(refused) if refused.model == reply.model => self.refused = None,
            _ => {}
        }
        // The original has the thought, too. If there's nothing else yet, that's still worth keeping.
        let kept = has_content(reply) || (is_made_way && reply.native.is_some());
        if kept {
            self.tell(Message::Assistant(reply.clone()));
        }
        let Some(usage) = &reply.usage else { return };
        self.carried.usage += *usage;
        // No request is empty, so zero means that the server doesn't know.
        if usage.input > 0 {
            let counted = Counted {
                tokens: usage.input,
                estimate: context::estimate(self, sent),
            };
            let family = context::family(&reply.model).to_owned();
            // Nobody has counted that one. But it's still the best guess for the next request.
            if !is_made_way {
                self.carried.counted.insert(family, counted);
            }
            self.measured = Some(Measured {
                model: reply.model.clone(),
                input: usage.input,
                tokens: usage.input + if kept { usage.output } else { 0 },
                sent,
                messages: self.history.len(),
            });
        }
    }

    /// What was refused by the model that's asked now. Others may have no problem with it, and it can be
    /// the very task that they're at.
    pub fn refused(&self) -> Option<&Refused> {
        self.refused_by(&self.carried.model.model)
    }

    pub fn refused_by(&self, model: &str) -> Option<&Refused> {
        let refused = self.refused.as_ref();
        refused.filter(|refused| refused.model == model)
    }

    /// If a model refuses now, that's probably because of something in here: everything after the last
    /// answer.
    ///
    /// If a reply has made way, nobody knows whether it would have become a refusal. But what the user had
    /// asked for before that and what was finished never go out. That would be worse than a model that goes
    /// on refusing. The same goes for a summary, because nothing would be left without it.
    fn new_part(&self) -> Range<usize> {
        let is_last = |message: &Arc<Message>| is_answer(message) || is_made_way(message);
        let last = self.history.iter().rposition(is_last);
        let last = last.max(self.stretch.as_ref().and_then(|head| head.summary));
        last.map_or(0, |last| last + 1)..self.history.len()
    }

    /// Whether the last request had the original of a reply that has [made way](made_way). Nothing has
    /// shown yet that its server accepts that, and that its model goes on from there.
    pub fn may_mind_way(&self) -> bool {
        // The user may have chosen another one since then.
        let asked = self.whom.last().map(|asked| context::family(&asked.model));
        made_way(&self.history).any(|(_, reply)| Some(context::family(&reply.model)) == asked)
    }

    /// Whether the last request had an image or a recording that the server of its model has never taken.
    pub fn may_mind_files(&self) -> bool {
        self.new_files().next().is_some()
    }

    fn lose_new_files(&mut self) {
        for (place, rest) in self.new_files().collect::<Vec<_>>() {
            self.history[place] = rest;
        }
    }

    /// The messages with files that this model has never answered to, and what's left of them without those.
    /// Others may have had fewer objections, or never got what's in there: if they can't hear, they only had
    /// a text for a recording.
    fn new_files(&self) -> impl Iterator<Item = (usize, Arc<Message>)> {
        let model = &self.carried.model;
        let is_answer = |message: &Arc<Message>| matches!(&**message, Message::Assistant(it) if it.model == model.model);
        let last = self.history.iter().rposition(is_answer);
        let messages = self.history.iter().enumerate();
        let new = messages.skip(last.map_or(0, |last| last + 1));
        new.filter_map(move |(place, message)| {
            Some((place, context::without_files(message, model)?))
        })
    }

    /// Whether the model would get its own words last. No server accepts that.
    pub fn ends_with_made_way(&self) -> bool {
        let last = self.history.last().map(|message| &**message);
        matches!(last, Some(Message::Assistant(reply)) if reply.stop.is_made_way())
    }

    fn set_phase(&mut self, id: ExecutionId, change: impl FnOnce(Phase) -> Phase) {
        if let Some(call) = self.calls.iter_mut().find(|call| call.id == id) {
            let phase = std::mem::replace(&mut call.phase, Phase::Planned);
            call.phase = change(phase);
        }
    }

    fn leave_in_background(&mut self, ended: &CallEnded) {
        let call = self.calls.iter().find(|call| call.id == ended.call);
        if let Some(kind) = ended.background
            && let Some(Phase::Started {
                about, since, by, ..
            }) = call.map(|call| &call.phase)
        {
            let turn = self.carried.turn.as_ref();
            let mut all: Vec<GrantId> = turn.map(|turn| turn.by.clone()).unwrap_or_default();
            let approved_by = by.filter(|by| !all.contains(by));
            all.extend(approved_by);
            self.carried.background.push(InBackground {
                call: ended.call,
                kind,
                title: about.title.clone(),
                since: *since,
                turn: turn.map(|turn| turn.id),
                work: turn.and_then(|turn| turn.work),
                details: ended.details.clone(),
                by: all,
                approved_by,
                is_silent: false,
            });
        }
    }

    fn remember(&mut self, ended: &CallEnded) {
        let Some(state) = &ended.state else { return };
        if let Some(call) = self.calls.iter().find(|call| call.id == ended.call) {
            let tool = call.call.name.clone();
            self.carried.tool_states.insert(tool, state.clone());
        }
    }

    fn note_done(&mut self, ended: &CallEnded) {
        // The others never ran.
        let has_run = matches!(ended.end, CallEnd::Finished | CallEnd::Cancelled);
        let call = self.calls.iter().find(|call| call.id == ended.call);
        if let Some(PlannedCall { call, .. }) = call.filter(|_| has_run) {
            self.fresh.calls.push(DoneCall {
                call: ended.call,
                tool: call.name.clone(),
                arguments: call.arguments.clone(),
                parts: ended.parts.clone(),
                is_error: ended.is_error,
            });
        }
    }

    /// Once all calls have ended, the model gets their results in the order of the calls, not in
    /// the order in which they happened to end.
    fn finish_calls(&mut self, at: Timestamp) {
        let all_ended = self
            .calls
            .iter()
            .all(|call| matches!(call.phase, Phase::Ended(_)));
        if !all_ended {
            return;
        }
        for PlannedCall {
            id, call, phase, ..
        } in std::mem::take(&mut self.calls)
        {
            let Phase::Ended(ended) = phase else { continue };
            self.carried.streak.count(&call, &ended);
            if ended.end == CallEnd::Denied {
                self.against.push(self.history.len());
                if let Some(turn) = self.carried.turn.as_ref().map(|turn| turn.id) {
                    self.hear(turn, at);
                }
            }
            self.tell(Message::ToolResult(ToolResult {
                call_id: call.id,
                parts: ended.parts,
                is_error: ended.is_error,
                execution: Some(id),
            }));
        }
    }

    fn tell(&mut self, message: Message) {
        self.history.push(Arc::new(message));
    }

    /// The next message has words of the user.
    fn hear(&mut self, turn: PromptId, at: Timestamp) {
        let last = self.sayings.iter().map(|it| match it.missing {
            Some(missing) => missing.last.number.max(it.origin.number),
            None => it.origin.number,
        });
        let number = last.max().unwrap_or(0) + 1;
        self.sayings.push(Saying {
            place: self.history.len(),
            origin: Origin { number, turn, at },
            missing: None,
        });
    }

    /// Whether the results of the last calls have all of this in them, word for word.
    pub fn is_in_results(&self, message: &UserMessage) -> bool {
        let latest = self.history.iter().rev().map(|message| &**message);
        let latest = latest.take_while(|message| !matches!(message, Message::Assistant(_)));
        let parts = latest.filter_map(|message| match message {
            Message::ToolResult(result) => Some(&result.parts),
            _ => None,
        });
        let texts = parts.flatten().filter_map(|part| match part {
            Part::Text(text) => Some(text),
            Part::Image { .. } | Part::File { .. } => None,
        });
        message.parts.iter().all(|part| match part {
            Part::Text(text) => texts.clone().any(|result| result.contains(text.trim())),
            Part::Image { .. } | Part::File { .. } => false,
        })
    }

    /// Whether something of this work can start by itself when nothing is running any more.
    pub fn goes_on_with(&self, work: Option<PromptId>) -> bool {
        let turn = self.carried.turn.as_ref().filter(|turn| turn.is_stopped());
        let ends = turn.is_some_and(|turn| turn.work == work) && !self.is_answered();
        !ends && !self.carried.is_broken_off(work)
    }

    /// The one that goes before all others.
    fn next(&self) -> Option<&Prompt> {
        let next = self.carried.next?;
        let mut waiting = self.carried.waiting.iter();
        waiting.find(|prompt| prompt.id == next)
    }

    /// The next prompt that gets a turn of its own.
    pub fn next_prompt(&self) -> Option<&Prompt> {
        let carried = &self.carried;
        let find = |delivery| {
            let mut waiting = carried.waiting.iter();
            waiting.find(|it| it.delivery == delivery && !carried.is_broken_off(it.work))
        };
        self.next()
            .or_else(|| find(Delivery::Steer))
            .or_else(|| find(Delivery::Queue))
            .or_else(|| find(Delivery::Wake))
    }

    /// The one for which the running turn has to make way.
    pub fn next_steering(&self) -> Option<&Prompt> {
        let turn = self.carried.turn.as_ref()?;
        let steers = |prompt: &&Prompt| {
            let may_steer = !prompt.from_agent || turn.work == prompt.work;
            let is_held = self.carried.is_broken_off(prompt.work);
            let is_new = !turn.older.contains(&prompt.id);
            prompt.delivery == Delivery::Steer && may_steer && !is_held && is_new
        };
        let mut waiting = self.carried.waiting.iter();
        self.next().filter(steers).or_else(|| waiting.find(steers))
    }

    /// Everything in here, to compare a running agent with a restored one.
    pub fn to_json(&self) -> Value {
        let mut known: Vec<_> = self.known.values().collect();
        known.sort_by_key(|known| known.id);
        serde_json::json!({
            "carried": self.carried,
            "stretch": self.stretch.as_ref().map(|head| serde_json::json!({
                "system": head.system,
                "trust": head.trust,
                "tools": head.tools,
                "messages": head.messages,
                "summary": head.summary,
                "too_long": head.too_long,
                "made_for": head.made_for,
                "short_cache": head.short_cache,
            })),
            "history": self.history.iter().map(serde_json::to_string)
                .collect::<Result<Vec<_>, _>>().unwrap_or_default(),
            "against": self.against,
            "sayings": self.sayings,
            "measured": self.measured.as_ref().map(|measured| format!("{measured:?}")),
            "whom": self.whom.iter().map(|asked| format!("{asked:?}")).collect::<Vec<_>>(),
            "seen": self.seen,
            "answered": self.answered.as_ref().map(|answered| format!("{answered:?}")),
            "refused": self.refused.as_ref().map(|refused| format!("{refused:?}")),
            "calls": self.calls.iter().map(|call| format!("{call:?}")).collect::<Vec<_>>(),
            "fresh": format!("{:?}", self.fresh),
            "known": known.iter().map(|known| format!("{known:?}")).collect::<Vec<_>>(),
        })
    }
}

/// When a request was sent that was over at `end`. If somebody has set the clock back since then,
/// that's all we know.
pub(super) fn sent_at(request: RequestId, end: Timestamp) -> Timestamp {
    time_of(request.0).map_or(end, |sent| sent.min(end))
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
        // That wasn't up to the model.
        stop if stop.is_made_way() => None,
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

/// The replies that have [made way](StopReason::made_way) since the last complete one, and their places.
/// Only those that still have their original: what a model was thinking there is in nothing else yet. If
/// the user steers several times in a row, there's more than one.
pub(super) fn made_way(
    history: &[Arc<Message>],
) -> impl Iterator<Item = (usize, &AssistantMessage)> {
    let last = history.iter().rposition(|message| is_answer(message));
    let start = last.map_or(0, |last| last + 1);
    let places = history.iter().enumerate().skip(start);
    places.filter_map(|(place, message)| match &**message {
        Message::Assistant(reply) if reply.stop.is_made_way() && reply.native.is_some() => {
            Some((place, reply))
        }
        _ => None,
    })
}

/// From here on, models only get what people can read of [those](made_way).
pub(super) fn lose_originals(history: &mut [Arc<Message>]) {
    let places: Vec<usize> = made_way(history).map(|(place, _)| place).collect();
    for place in places {
        history[place] = context::without_original(&history[place]);
    }
}

/// Whether nothing follows from a reply without calls. `cut_off` includes this one.
pub(super) fn says_last_word(reply: &AssistantMessage, cut_off: u32) -> bool {
    match ends_early(reply) {
        None => reply.stop != StopReason::Refusal && !reply.stop.is_made_way(),
        // It was asked already, so it really has nothing more to say.
        Some(EndsEarly::Empty) => cut_off > 1,
        Some(EndsEarly::OutputLimit | EndsEarly::NoCall) => false,
    }
}

/// [`AssistantMessage::stop`] if the user stopped the model while it was writing.
pub(super) const CUT_SHORT: &str = "stopped";

/// Whether this shows that a model has accepted everything before it. If a reply didn't come to its end,
/// nobody knows how that would have been.
fn is_answer(message: &Message) -> bool {
    match message {
        Message::Assistant(reply) => match &reply.stop {
            StopReason::Refusal => false,
            stop if stop.is_made_way() => false,
            StopReason::Other(why) => why != CUT_SHORT,
            _ => true,
        },
        _ => false,
    }
}

fn is_made_way(message: &Message) -> bool {
    matches!(message, Message::Assistant(reply) if reply.stop.is_made_way())
}

/// A reply without text or calls means nothing to a model, and some servers reject it.
fn has_content(reply: &AssistantMessage) -> bool {
    reply.parts.iter().any(|part| match part {
        AssistantPart::Text(text) => !text.trim().is_empty(),
        AssistantPart::ToolCall(_) => true,
        AssistantPart::Thinking(_) => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Otherwise, nobody could open such a session any more after going back to this version.
    #[test]
    fn a_reason_that_only_a_newer_version_knows_starts_nothing() {
        let other = r#"{ "work": "01a2c7e8-3656-7722-a3a3-a4a49d78e2d7", "why": "sleeps" }"#;
        let other: Other = serde_json::from_str(other).unwrap();
        assert_eq!(other.why, Why::Stopped);
    }
}
