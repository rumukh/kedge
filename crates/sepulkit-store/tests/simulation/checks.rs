//! What must always hold. This looks only at the saved log, at what goes to the model and the
//! tools, and at what clients are told, never at the inside of an agent.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

use sepulkit_core::{
    agent::{
        Agent, Call, CallEnd, CallState, Delivery, Ended, Entry, Event, FailureKind, InBackground,
        Item, Left, Limits, MOST_REMINDERS, Matter, Moment, NoteReason, Prompt, Record,
        StretchReason, Turn, TurnEnd, TurnHead, Work,
    },
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{AssistantMessage, AssistantPart, Message, Part, StopReason, Usage},
    model::{Asked, ModelRequest},
    time::Timestamp,
    tool::Background,
};
use serde_json::Value;

use crate::{
    disk::text_of,
    fakes::{HALF_A_SUMMARY, flag, is_summary, trust, words_of},
    world::Time,
};

/// How long a server has a conversation in its cache.
const HOUR: Time = 60 * 60_000;

#[derive(Default)]
pub struct Checks {
    /// Clients were told that these are saved.
    pub acknowledged: HashSet<PromptId>,
    /// Questions that a client has answered with yes. Maybe the answer never arrived.
    pub approved_by_clients: HashSet<ExecutionId>,
    /// Prompts that a client has taken back. Maybe that never arrived.
    pub removed_by_clients: HashSet<PromptId>,
    /// What the agent itself wanted to end in the background. Maybe that never arrived.
    pub stopped_by_agent: HashSet<ExecutionId>,
    /// From now on, nothing starts any more that came with this right.
    pub lost: Option<GrantId>,
    pub parallel_calls: usize,
    /// `None` if the host doesn't know its models. Then nobody can say how large a request is.
    pub after_break: Option<u64>,
    /// Then the host can't know how long a break was.
    pub clock_was_set: bool,
    /// How long the servers of some models keep a conversation, from its first request on.
    pub promises: HashMap<String, Time>,
    /// The user's choice.
    pub model: String,
    /// The same for the folder.
    pub is_trusted: bool,

    accepted: HashMap<PromptId, Prompt>,
    removed: HashSet<PromptId>,
    started: HashSet<PromptId>,
    turn: Option<PromptId>,
    /// With which right somebody has started or resumed it.
    turn_by: Vec<GrantId>,
    /// Whose work the last turn does or has done.
    work: Option<PromptId>,
    /// The same for what a call has left in the background, also after its end.
    works: HashMap<ExecutionId, Option<PromptId>>,
    /// The same for prompts that haven't started.
    waiting: HashMap<PromptId, Option<PromptId>>,
    /// The last turn of these works was stopped, has failed or was refused. So nothing of them starts by
    /// itself. `None` stands for the user's own.
    broken_off: HashSet<Option<PromptId>>,
    /// The one of the very last turn, if that wasn't the user's own.
    last_broken_off: Option<PromptId>,
    /// Somebody has steered the last turn, and this was its work.
    steered: Option<PromptId>,
    /// These works have used up what they may cost.
    halted: HashSet<PromptId>,
    calls: HashMap<ExecutionId, Planned>,
    /// Of the last reply.
    step: Vec<ExecutionId>,
    /// The last reply was a refusal.
    refused: bool,
    /// Every call that a tool has really run.
    executed: HashSet<ExecutionId>,
    running: HashMap<ExecutionId, bool>,
    /// These can take their time, because they were told to stop or to let go.
    were_told: HashSet<ExecutionId>,
    detached: HashSet<ExecutionId>,
    background: HashMap<ExecutionId, Background>,
    /// What this host was told to end there.
    ends_wanted: HashSet<ExecutionId>,
    ended_in_background: HashSet<ExecutionId>,
    /// The agent was told that they do nothing.
    silent: HashSet<ExecutionId>,
    /// This has just ended, so the agent has to hear it, unless it may know that already.
    untold: Option<(ExecutionId, bool)>,
    /// When the notes were saved that may start a turn.
    wakes: HashMap<PromptId, Timestamp>,
    /// It was only stopped because a device is lost. The user hasn't stopped anything.
    goes_on: bool,
    tool_states: HashMap<String, Value>,
    stretches: usize,
    /// When the current one has begun.
    began: Time,
    last_request: Option<(usize, Vec<String>)>,
    sent: HashMap<RequestId, Sent>,
    /// Who was asked in this stretch, whatever has become of the request.
    whom: Vec<Whom>,
    /// Who has written the replies in this stretch, and where they are in the history.
    replies: Vec<(usize, Whom)>,
    /// What the last request has said about that.
    last_asked: Vec<Asked>,
    /// The last one with an answer. The server has it in its cache.
    answered: Option<Sent>,
    /// How often it came once more, only to stay there.
    kept: usize,
    /// That has failed or found nothing. It doesn't come again before the next answer.
    has_failed: bool,
    /// The user has reached a limit, so it never comes again.
    is_refused: bool,
    /// What the next request has to contain.
    expected: Vec<String>,
    /// Others were asked about these.
    heard_prompts: HashSet<String>,
    heard_calls: HashSet<ExecutionId>,
    /// That others were asked is saved before it happens.
    asked: usize,
    consulted: usize,
    /// How often this turn went on because of a note at its end.
    reminders: u32,
    /// The model has said its last word.
    is_ending: bool,

    pub counts: Counts,
}

/// Shows that the simulation really gets into all these situations.
#[derive(Clone, Debug, Default)]
pub struct Counts {
    pub crashes: usize,
    pub handovers: usize,
    pub prompts: usize,
    pub executed: usize,
    pub lost_calls: usize,
    pub summaries: usize,
    /// Conversations that were too long when another model took over, so that it was only told what
    /// had happened.
    pub told: usize,
    pub stretches: usize,
    /// Outputs in requests that say where the whole one is.
    pub found_again: usize,
    /// Conversations that got smaller because of a long break.
    pub breaks: usize,
    /// Requests that only kept a conversation in the cache.
    pub kept: usize,
    /// Requests in conversations where the model or the effort has changed.
    pub changed: usize,
    pub failed_requests: usize,
    pub stopped: usize,
    /// Stopped by a limit of what they may cost.
    pub halted: usize,
    pub failed_turns: usize,
    pub steered: usize,
    /// Calls that didn't run because a new prompt came first.
    pub overtaken: usize,
    /// Some of them were waiting for an approval.
    pub unanswered: usize,
    pub refused: usize,
    pub refused_again: usize,
    pub too_early: usize,
    pub approvals: usize,
    pub consulted: usize,
    pub advised: usize,
    pub reminded: usize,
    pub taken_back: usize,
    /// How often the user has changed their mind about the folder, and the next request knew it.
    pub new_trust: usize,
    /// Calls that have left something in the background.
    pub background: usize,
    /// Some of them only because nobody could wait for them.
    pub let_go: usize,
    /// How much of that has moved on to another host.
    pub moved: usize,
    /// How often something was gone after a start.
    pub gone: usize,
    /// Tasks that have done nothing for a long time.
    pub silent: usize,
    /// Turns that have started because of the background.
    pub woken: usize,
    /// Some of them for something that has nothing to do with what the user does.
    pub apart: usize,
    /// Turns that have started although something else was broken off, and stays like that.
    pub beside: usize,
}

#[derive(Clone)]
struct Sent {
    /// In the server's cache, its time starts over whenever it comes again.
    at: Time,
    stretch: usize,
    whom: Whom,
    asked: Vec<Asked>,
    lines: Vec<String>,
}

/// A model and an effort.
type Whom = (String, Option<String>);

struct Planned {
    tool: String,
    /// No two calls have the same ones.
    arguments: String,
    asked: bool,
    approved: bool,
    approved_by: Option<GrantId>,
    started: bool,
    end: Option<CallEnd>,
}

impl Counts {
    pub fn add(&mut self, more: &Counts) {
        self.crashes += more.crashes;
        self.handovers += more.handovers;
        self.prompts += more.prompts;
        self.executed += more.executed;
        self.lost_calls += more.lost_calls;
        self.summaries += more.summaries;
        self.told += more.told;
        self.stretches += more.stretches;
        self.found_again += more.found_again;
        self.breaks += more.breaks;
        self.kept += more.kept;
        self.changed += more.changed;
        self.failed_requests += more.failed_requests;
        self.stopped += more.stopped;
        self.halted += more.halted;
        self.failed_turns += more.failed_turns;
        self.steered += more.steered;
        self.overtaken += more.overtaken;
        self.unanswered += more.unanswered;
        self.refused += more.refused;
        self.refused_again += more.refused_again;
        self.too_early += more.too_early;
        self.approvals += more.approvals;
        self.consulted += more.consulted;
        self.advised += more.advised;
        self.reminded += more.reminded;
        self.taken_back += more.taken_back;
        self.new_trust += more.new_trust;
        self.background += more.background;
        self.let_go += more.let_go;
        self.moved += more.moved;
        self.gone += more.gone;
        self.silent += more.silent;
        self.woken += more.woken;
        self.apart += more.apart;
        self.beside += more.beside;
    }
}

impl Checks {
    /// Everything that was saved since the last time.
    pub fn saved(&mut self, entries: &[Entry], now: Time) {
        for entry in entries {
            self.background(entry);
            self.record(&entry.record, now);
        }
        let is_told = self.untold.take().is_none_or(|(_, may_know)| may_know);
        assert!(is_told, "the agent doesn't hear about its end");
        for prompt in &self.acknowledged {
            assert!(
                self.accepted.contains_key(prompt),
                "a client was told that {prompt} is saved, but it isn't"
            );
        }
    }

    /// What goes on although its call has returned.
    fn background(&mut self, entry: &Entry) {
        match &entry.record {
            Record::CallEnded(ended) => {
                let Some(kind) = ended.background else { return };
                assert_eq!(ended.end, CallEnd::Finished);
                self.background.insert(ended.call, kind);
                self.works.insert(ended.call, self.work);
                self.counts.background += 1;
                let wanted = self.calls[&ended.call].arguments.contains("\"background\"");
                self.counts.let_go += usize::from(!wanted);
            }
            Record::BackgroundEnded { call, end, .. } => {
                assert!(
                    self.background.remove(call).is_some(),
                    "it has ended before"
                );
                assert!(self.ended_in_background.insert(*call));
                // If the agent has stopped it, it knows that. But somebody else may have been faster.
                let may_know = *end == CallEnd::Cancelled && self.stopped_by_agent.contains(call);
                self.untold = Some((*call, may_know));
                self.counts.gone += usize::from(*end == CallEnd::Unknown);
            }
            Record::PromptAccepted(prompt) if prompt.ended.is_some() => {
                let known = self.accepted.get(&prompt.id);
                if known.is_none() {
                    let ended = self.untold.take().map(|(call, _)| call);
                    let about = prompt.ended.as_ref().map(|it| it.what.call);
                    assert_eq!(ended, about, "nothing has ended");
                    if prompt.delivery == Delivery::Wake {
                        self.wakes.insert(prompt.id, entry.at);
                    }
                }
                assert!(known.is_none_or(|known| known.message == prompt.message));
            }
            Record::PromptAccepted(prompt) => {
                self.waiting.insert(prompt.id, prompt.work);
                let is_new = !self.accepted.contains_key(&prompt.id);
                if prompt.silent.is_none() && prompt.delivery != Delivery::Note {
                    self.broken_off.remove(&prompt.work);
                    if prompt.delivery == Delivery::Wake {
                        // The ID of this one doesn't say when that was, so it doesn't wait for others.
                        self.wakes.insert(prompt.id, Timestamp(0));
                    }
                    // The user has something new to say, and doesn't let the last turn go on.
                    if prompt.work.is_none()
                        && !prompt.from_agent
                        && let Some(last) = self.last_broken_off.take()
                    {
                        self.hand_over(last);
                    }
                }
                if let Some(call) = prompt.silent.filter(|_| is_new) {
                    let kind = self.background.get(&call);
                    assert_eq!(kind, Some(&Background::Task), "nobody waits for it");
                    assert!(self.silent.insert(call), "the agent knows that");
                    self.wakes.insert(prompt.id, entry.at);
                    self.counts.silent += 1;
                }
            }
            Record::TurnStarted { turn, work, .. } => {
                let prompt = &self.accepted[turn];
                let is_woken = prompt.delivery == Delivery::Wake;
                assert_eq!(*work, self.work_of(prompt), "it's about something else");
                // Whoever does the same work doesn't take over.
                if let Some(steered) = self.steered.take().filter(|it| Some(*it) != *work) {
                    self.hand_over(steered);
                }
                self.work = *work;
                self.last_broken_off = None;
                self.counts.apart += usize::from(is_woken && work.is_some());
                if is_woken {
                    let waited = entry.at.since(self.wakes[turn]);
                    let is_enough = waited >= Limits::default().gather;
                    assert!(
                        is_enough || self.clock_was_set,
                        "nothing else can come along"
                    );
                    let is_over = self.broken_off.contains(work);
                    assert!(!is_over, "it was stopped or has failed");
                    self.counts.woken += 1;
                }
                let others = self.broken_off.iter().filter(|it| *it != work);
                self.counts.beside += usize::from(others.count() > 0);
                self.broken_off.remove(work);
                self.waiting.remove(turn);
            }
            Record::Noted {
                prompt: Some(note), ..
            } => {
                let note = &self.accepted[note];
                let is_own = self.work_of(note) == self.work;
                assert!(is_own || note.delivery == Delivery::Note, "somebody else's");
            }
            Record::TurnResumed { .. } => {
                self.broken_off.remove(&self.work);
                self.last_broken_off = None;
                self.halted.retain(|halted| Some(*halted) != self.work);
            }
            Record::StopWanted { goes_on, .. } => {
                assert!(!goes_on || self.lost.is_some(), "the user has stopped it");
                self.goes_on = *goes_on;
            }
            Record::TurnEnded { end, .. } => match end {
                TurnEnd::Completed => {}
                TurnEnd::Steered => self.steered = self.work,
                TurnEnd::Refused | TurnEnd::Failed(_) => {
                    self.broken_off.insert(self.work);
                    self.last_broken_off = self.work;
                }
                TurnEnd::Stopped | TurnEnd::Unfinished => {
                    self.work.into_iter().for_each(|work| self.hand_over(work));
                    if !self.goes_on {
                        self.broken_off.insert(None);
                    }
                }
            },
            _ => {}
        }
    }

    /// Whose work a prompt is. That can change until it starts a turn.
    fn work_of(&self, prompt: &Prompt) -> Option<PromptId> {
        let ended = prompt.ended.as_ref().map(|it| it.what.call);
        match ended.or(prompt.silent) {
            Some(call) => self.works[&call],
            None => self.waiting.get(&prompt.id).copied().unwrap_or(prompt.work),
        }
    }

    /// Whether this prompt waits until somebody goes on with its work.
    pub fn is_broken_off(&self, prompt: &Prompt) -> bool {
        self.broken_off.contains(&self.work_of(prompt))
    }

    /// Something that isn't the user's own, and that nobody has gone on with.
    pub fn newest_broken_off(&self) -> Option<PromptId> {
        self.broken_off.iter().copied().flatten().max()
    }

    /// What this work has left is the user's from now on.
    fn hand_over(&mut self, work: PromptId) {
        self.broken_off.remove(&Some(work));
        let left = self.works.values_mut().chain(self.waiting.values_mut());
        left.filter(|it| **it == Some(work))
            .for_each(|it| *it = None);
    }

    pub fn halts(&mut self, work: PromptId, halts: bool) {
        match halts {
            true => self.halted.insert(work),
            false => self.halted.remove(&work),
        };
    }

    fn record(&mut self, record: &Record, now: Time) {
        match record {
            Record::PromptAccepted(prompt) => {
                assert!(
                    !self.started.contains(&prompt.id),
                    "accepted after its start"
                );
                assert!(!self.removed.contains(&prompt.id), "came back");
                let text = text_of(&prompt.message);
                let twin = self
                    .accepted
                    .values()
                    .find(|other| other.id != prompt.id && text_of(&other.message) == text);
                let is_end = prompt.ended.is_some();
                assert!(twin.is_none() || is_end, "\"{text}\" was accepted twice");
                self.accepted.insert(prompt.id, prompt.clone());
            }
            Record::PromptRemoved { id } => {
                assert!(self.accepted.contains_key(id) && !self.started.contains(id));
                assert!(self.removed.insert(*id));
                assert!(
                    self.removed_by_clients.contains(id) || self.is_lost(self.accepted[id].by),
                    "nobody has taken it back"
                );
            }
            Record::TurnStarted { turn, message, .. } => {
                assert!(self.turn.is_none(), "two turns at once");
                self.starts(*turn);
                assert_eq!(message, &self.accepted[turn].message);
                self.expected.extend(first_text(&message.parts));
                self.turn = Some(*turn);
                self.turn_by = self.accepted[turn].by.into_iter().collect();
                assert!(!self.has_lost_turn(), "a lost device goes on");
                self.reminders = 0;
                self.is_ending = false;
                self.counts.prompts += 1;
            }
            Record::TurnResumed { turn, by } => {
                assert!(self.turn.is_none() && self.started.contains(turn));
                self.turn = Some(*turn);
                self.turn_by = by.iter().copied().collect();
            }
            Record::TurnEnded { turn, end } => {
                assert_eq!(self.turn.take(), Some(*turn));
                self.all_calls_have_ended();
                assert!(*end == TurnEnd::Stopped || !self.has_lost_turn());
                match end {
                    TurnEnd::Stopped => self.counts.stopped += 1,
                    TurnEnd::Failed(failure) if failure.kind == FailureKind::Limit => {
                        self.counts.halted += 1;
                    }
                    TurnEnd::Failed(_) => self.counts.failed_turns += 1,
                    TurnEnd::Steered => self.counts.steered += 1,
                    TurnEnd::Refused => self.counts.refused += 1,
                    _ => {}
                }
            }
            Record::Noted {
                prompt,
                message,
                why,
            } => {
                assert!(self.turn.is_some());
                self.counts.too_early += usize::from(*why == NoteReason::CutOff);
                let is_advice = *why == NoteReason::Advice;
                self.counts.advised += usize::from(is_advice);
                if std::mem::take(&mut self.is_ending) && is_advice {
                    self.reminders += 1;
                    self.counts.reminded += 1;
                    assert!(self.reminders <= MOST_REMINDERS, "it never comes to an end");
                }
                if let Some(prompt) = prompt {
                    self.starts(*prompt);
                }
                self.expected.extend(first_text(&message.parts));
            }
            Record::StretchStarted(stretch) => {
                self.all_calls_have_ended();
                if stretch.why == StretchReason::Break {
                    let is_real = self.clock_was_set || self.is_after_break(&self.model, now);
                    assert!(is_real, "there was no long break");
                    self.counts.breaks += 1;
                }
                self.counts.new_trust += usize::from(stretch.why == StretchReason::NewTrust);
                self.stretches += 1;
                self.began = now;
                self.whom.clear();
                self.replies.clear();
                self.last_asked.clear();
                self.counts.stretches += 1;
                self.counts.summaries += usize::from(stretch.summary.is_some());
                if self.turn.is_none() {
                    // The session has moved, so the tools start over.
                    self.tool_states.clear();
                }
            }
            Record::Consulted => {
                assert!(self.turn.is_some());
                self.all_calls_have_ended();
                self.asked += 1;
            }
            Record::Replied {
                request,
                reply,
                calls,
                ..
            } => {
                self.has_answered(*request, reply);
                self.all_calls_have_ended();
                self.is_ending = calls.is_empty();
                self.refused = reply.stop == StopReason::Refusal;
                let planned = reply.parts.iter().filter_map(|part| match part {
                    AssistantPart::ToolCall(call) => Some(call),
                    _ => None,
                });
                self.step.clone_from(calls);
                assert_eq!(planned.clone().count(), calls.len());
                for (call, id) in planned.zip(calls) {
                    let planned = Planned {
                        tool: call.name.clone(),
                        arguments: call.arguments.clone(),
                        asked: false,
                        approved: false,
                        approved_by: None,
                        started: false,
                        end: None,
                    };
                    let twin = self.calls.insert(*id, planned);
                    assert!(twin.is_none(), "two calls have the same ID");
                }
            }
            Record::RequestFailed { failure, .. } => {
                self.counts.failed_requests += 1;
                let is_refusal = failure.kind == FailureKind::Rejected;
                self.counts.refused_again += usize::from(is_refusal);
            }
            Record::ApprovalWanted { call, .. } => {
                let call = self.open_call(*call);
                assert!(!call.asked && !call.started);
                call.asked = true;
            }
            Record::Approved { call, by } => {
                assert!(self.approved_by_clients.contains(call), "nobody said yes");
                let call = self.open_call(*call);
                assert!(call.asked && !call.started);
                call.approved = true;
                call.approved_by = *by;
                self.counts.approvals += 1;
            }
            Record::CallStarted { call, .. } => {
                assert!(!self.has_steering(), "a new prompt has to come first");
                let call = self.open_call(*call);
                assert!(!call.started, "started twice");
                assert!(call.approved || !call.asked, "started without approval");
                call.started = true;
                let by = call.approved_by;
                assert!(!self.is_lost(by), "a lost device has approved it");
                assert!(!self.has_lost_turn(), "the agent works for a lost device");
            }
            Record::CallEnded(ended) => {
                let is_overtaken = ended.end == CallEnd::Skipped && self.has_steering();
                let call = self.open_call(ended.call);
                call.end = Some(ended.end);
                let is_unanswered = is_overtaken && call.asked && !call.approved;
                let ran = matches!(
                    ended.end,
                    CallEnd::Finished | CallEnd::Cancelled | CallEnd::Unknown
                );
                assert_eq!(ran, call.started, "{:?}", ended.end);
                let tool = call.tool.clone();
                if let Some(state) = &ended.state {
                    self.tool_states.insert(tool, state.clone());
                }
                self.counts.overtaken += usize::from(is_overtaken);
                self.counts.unanswered += usize::from(is_unanswered);
                self.running.remove(&ended.call);
                self.turn_by.extend(ended.by);
                self.counts.lost_calls += usize::from(ended.end == CallEnd::Unknown);
                assert!(!ended.parts.is_empty());
                // What a model refuses may go out, together with its answer.
                if !self.refused {
                    self.expected.extend(first_text(&ended.parts));
                }
            }
            Record::CutShort { request, reply, .. } => self.has_answered(*request, reply),
            Record::Refreshed {
                request,
                usage,
                failure,
            } => {
                self.kept += 1;
                self.counts.kept += 1;
                self.has_failed |= usage.is_none_or(|usage| usage.cache_read == 0);
                self.is_refused |= *failure == Some(FailureKind::RateLimited);
                if let (Some(answered), Some(_)) = (&mut self.answered, usage) {
                    answered.at = answered.at.max(self.sent[request].at);
                }
            }
            Record::ModelChosen(choice) => self.model.clone_from(&choice.model),
            Record::Asked { .. } => assert!(self.turn.is_some()),
            Record::PromptsOrdered { .. }
            | Record::StopWanted { .. }
            | Record::BackgroundEnded { .. } => {}
        }
    }

    /// Whether somebody has something to say that comes before everything else.
    fn has_steering(&self) -> bool {
        let waits = |id: &PromptId| !self.started.contains(id) && !self.removed.contains(id);
        // Another agent can only do that if it's about the same work.
        let may = |prompt: &Prompt| !prompt.from_agent || self.work_of(prompt) == self.work;
        let mut steering = self.accepted.values();
        steering.any(|it| it.delivery == Delivery::Steer && waits(&it.id) && may(it))
    }

    fn is_lost(&self, by: Option<GrantId>) -> bool {
        by.is_some() && by == self.lost
    }

    /// Whether the agent does what a lost device wants.
    fn has_lost_turn(&self) -> bool {
        self.lost.is_some_and(|lost| self.turn_by.contains(&lost))
    }

    fn has_answered(&mut self, request: RequestId, reply: &AssistantMessage) {
        self.answered = self.sent.get(&request).cloned();
        (self.kept, self.has_failed) = (0, false);
        // Only then it gets the reply back.
        let says_something = reply.parts.iter().any(|part| match part {
            AssistantPart::Text(text) => !text.trim().is_empty(),
            AssistantPart::ToolCall(_) => true,
            AssistantPart::Thinking(_) => false,
        });
        if let Some(last) = self.answered.as_ref().filter(|_| says_something) {
            // Two of the lines aren't messages.
            self.replies.push((last.lines.len() - 2, last.whom.clone()));
        }
    }

    /// Whether the server of this model has forgotten everything.
    fn is_after_break(&self, model: &str, now: Time) -> bool {
        let Some(last) = &self.answered else {
            return false;
        };
        let has_it =
            last.stretch == self.stretches && self.replies.iter().any(|(_, whom)| whom.0 == model);
        let promise = self.promises.get(model).filter(|_| has_it);
        let is_promised = promise.is_some_and(|time| now - self.began < *time);
        now - last.at >= HOUR && !is_promised
    }

    /// The last request comes once more, only to stay in the server's cache.
    pub fn keeps(&mut self, id: RequestId, request: &ModelRequest, now: Time) {
        assert_eq!(request.max_output_tokens, Some(1));
        let last = self.answered.clone().expect("nobody has answered yet");
        let is_same = last.stretch == self.stretches
            && last.whom == whom_of(request)
            && last.asked == request.asked
            && last.lines == lines_of(request);
        assert!(is_same, "the server doesn't know this one");
        let is_late = !self.clock_was_set && self.is_after_break(&request.model, now);
        assert!(!is_late, "the server has forgotten it");
        assert!(self.kept < 4, "the user doesn't come back that soon");
        assert!(!self.has_failed && !self.is_refused, "it didn't work");
        self.sent.insert(id, Sent { at: now, ..last });
    }

    pub fn has_moved(&self, folder: &Path) -> bool {
        let words = format!(" to {}. ", folder.display());
        let mut accepted = self.accepted.values();
        accepted.any(|prompt| text_of(&prompt.message).contains(&words))
    }

    fn starts(&mut self, prompt: PromptId) {
        assert!(self.accepted.contains_key(&prompt), "it was never accepted");
        assert!(!self.removed.contains(&prompt), "it was removed");
        assert!(self.started.insert(prompt), "{prompt} runs twice");
    }

    fn open_call(&mut self, id: ExecutionId) -> &mut Planned {
        assert!(self.step.contains(&id), "not a call of the last reply");
        let call = self.calls.get_mut(&id).unwrap();
        assert!(call.end.is_none(), "it has ended already");
        call
    }

    fn all_calls_have_ended(&self) {
        let open = self.step.iter().find(|id| self.calls[*id].end.is_none());
        assert!(open.is_none(), "{open:?} hasn't ended");
    }

    /// `tokens` is how large it is.
    pub fn request(&mut self, id: RequestId, request: &ModelRequest, now: Time, tokens: u64) {
        assert!(self.turn.is_some(), "a request without a turn");
        assert!(!self.has_lost_turn(), "the agent works for a lost device");
        let is_halted = self.work.is_some_and(|work| self.halted.contains(&work));
        assert!(!is_halted, "it costs more than it may");
        self.all_calls_have_ended();
        accepted_by_server(request);
        let lines = lines_of(request);
        let sent = Sent {
            at: now,
            stretch: self.stretches,
            whom: whom_of(request),
            asked: request.asked.clone(),
            lines: lines.clone(),
        };
        self.sent.insert(id, sent);
        let is_expensive = !self.clock_was_set && self.is_after_break(&request.model, now);
        if is_summary(request) {
            if request.history.len() > 1 {
                assert!(!is_expensive, "everything again for a summary");
                self.tells_whom(request);
            } else {
                assert_eq!(request.asked, [], "it knows nothing of this conversation");
            }
            return;
        }
        assert!(
            request.system.ends_with(trust(self.is_trusted)),
            "it follows the wrong rules"
        );
        self.leads_to_outputs(request);
        self.tells_whom(request);
        assert!(request.asked.starts_with(&self.last_asked));
        self.last_asked.clone_from(&request.asked);
        if let (Some(answered), Some(after_break)) = (&self.answered, self.after_break)
            && answered.stretch == self.stretches
            && is_expensive
        {
            // The newest part is only an estimate.
            let most = after_break * 3 / 2;
            assert!(tokens <= most, "{tokens} tokens at the full price");
        }
        if let Some((stretch, before)) = &self.last_request
            && *stretch == self.stretches
        {
            assert!(lines.starts_with(before), "what was sent has changed");
        }
        let everything = lines.join("\n");
        assert!(!everything.contains(HALF_A_SUMMARY));
        let summaries = everything
            .matches("The conversation became too long")
            .count();
        assert!(summaries <= 1, "{summaries} summaries");
        for words in self.expected.drain(..) {
            let words = serde_json::to_string(&words).unwrap();
            let words = words.trim_matches('"');
            // A stretch may cut long prompts, too.
            let start: String = words.chars().take(60).collect();
            let start = start.trim_end_matches('\\');
            assert!(
                everything.contains(start),
                "the model never hears \"{start}\""
            );
        }
        self.last_request = Some((self.stretches, lines));
    }

    /// Where something was cleared or left out, a command gets all of it. That has to be the output of the
    /// same call.
    fn leads_to_outputs(&mut self, request: &ModelRequest) {
        let mut calls = Vec::new();
        for message in &request.history {
            let result = match &**message {
                Message::Assistant(reply) => {
                    let parts = reply.parts.iter().rev();
                    calls = parts
                        .filter(|it| matches!(it, AssistantPart::ToolCall(_)))
                        .collect();
                    continue;
                }
                Message::ToolResult(result) => result,
                Message::User(_) => continue,
            };
            let Some(AssistantPart::ToolCall(call)) = calls.pop() else {
                panic!("a result without a call");
            };
            for part in &result.parts {
                let Part::Text(text) = part else { continue };
                let Some((_, end)) = text.split_once("To see it: sepulkit output ") else {
                    continue;
                };
                let end = end.split([' ', ']']).next().unwrap();
                let mut found = self.calls.iter();
                let is_same = |(id, planned): (&ExecutionId, &Planned)| {
                    id.to_string().ends_with(end)
                        && (&planned.tool, &planned.arguments) == (&call.name, &call.arguments)
                };
                assert!(found.any(is_same), "{end} is another call: {call:?}");
                self.counts.found_again += 1;
            }
        }
    }

    /// A provider finds out from this what the server has in its cache, and with which effort.
    fn tells_whom(&mut self, request: &ModelRequest) {
        self.whom.push(whom_of(request));
        let asked = &request.asked;
        let Some(last) = asked.last() else {
            let is_same = |whom: &Whom| *whom == self.whom[0];
            assert!(self.whom.iter().all(is_same), "nobody says so");
            return;
        };
        // There may also be one that never went out, because the host has died just before.
        self.counts.changed += 1;
        let whom = |asked: &Asked| (asked.model.clone(), asked.effort.clone());
        assert_eq!((asked[0].from, whom(last)), (0, whom_of(request)));
        assert!(last.from <= request.history.len());
        let mut pairs = asked.windows(2);
        assert!(pairs.all(|it| it[0].from <= it[1].from && whom(&it[0]) != whom(&it[1])));
        for (index, by) in &self.replies {
            // A summary is written without the last reply.
            if let Some(Message::Assistant(_)) = request.history.get(*index).map(|it| &**it) {
                let before = asked.iter().rfind(|it| it.from <= *index);
                assert_eq!(whom(before.unwrap()), *by, "reply {index} in {asked:?}");
            }
        }
    }

    pub fn consults(&mut self, moment: &Moment) {
        self.consulted += 1;
        self.counts.consulted += 1;
        // A crash may keep them from hearing something, but nobody hears it twice.
        assert!(self.consulted <= self.asked, "asked before that was saved");
        assert!(self.running.is_empty(), "something still runs");
        match &moment.about {
            Matter::Request { prompt, calls } => {
                if let Some(prompt) = prompt {
                    let is_new = self.heard_prompts.insert(text_of(prompt));
                    assert!(is_new, "somebody hears twice about a prompt");
                }
                for call in calls {
                    assert!(self.executed.contains(&call.call), "it never ran");
                    let is_new = self.heard_calls.insert(call.call);
                    assert!(is_new, "somebody hears twice about a call");
                }
            }
            Matter::End { notes } => {
                assert!(self.is_ending, "the model isn't done");
                assert_eq!(*notes, self.reminders);
            }
        }
    }

    pub fn wants_check(&self, work: &Work) {
        let call = &self.calls[&work.call];
        assert!(!call.started && call.end.is_none());
        assert_eq!(work.state, self.tool_states.get(&work.tool).cloned());
        let others = self.running.values();
        assert!(
            others.copied().all(|read_only| read_only),
            "checked too early"
        );
    }

    pub fn runs(&mut self, work: &Work) {
        let call = &self.calls[&work.call];
        assert!(call.started, "it runs before that was saved");
        assert!(!flag(work, "ask") || call.approved, "nobody approved it");
        assert_eq!(work.tool, call.tool);
        assert_eq!(work.state, self.tool_states.get(&work.tool).cloned());
        let words = words_of(work);
        assert!(self.executed.insert(work.call), "{words} runs twice");
        self.counts.executed += 1;
        let read_only = flag(work, "read");
        if read_only {
            assert!(self.running.values().all(|read_only| *read_only));
            assert!(self.running.len() < self.parallel_calls);
        } else {
            assert!(self.running.is_empty(), "something else runs");
        }
        self.running.insert(work.call, read_only);
    }

    pub fn cancels(&mut self, call: ExecutionId) {
        assert!(self.running.contains_key(&call), "it doesn't run");
        self.were_told.insert(call);
    }

    pub fn detaches(&mut self, call: ExecutionId) {
        assert!(self.running.contains_key(&call), "it doesn't run");
        assert!(self.detached.insert(call), "it knows that already");
        self.were_told.insert(call);
    }

    /// If somebody has something new to say, nobody just waits for what's still running.
    pub fn makes_way(&self) {
        let mut running = self.running.keys();
        assert!(!self.has_steering() || running.all(|call| self.were_told.contains(call)));
    }

    /// The agent waits for every task that does something, for what it hasn't heard yet, and for nothing
    /// else.
    pub fn waits(&self, agent: &Agent) {
        let found: BTreeSet<ExecutionId> = agent.waits_for().map(|it| it.call).collect();
        let tasks = self.background.iter();
        let tasks = tasks.filter(|(_, kind)| **kind == Background::Task);
        let (silent, others): (Vec<_>, Vec<_>) = tasks
            .map(|(call, _)| *call)
            .partition(|call| self.silent.contains(call));
        let news = self.accepted.iter().filter(|(id, note)| {
            let is_over = self.started.contains(id) || self.removed.contains(id);
            note.delivery == Delivery::Wake && !is_over
        });
        let is_of = |work, call: &ExecutionId| self.works[call] == Some(work);
        for work in self.works.values().flatten() {
            let mut notes = news.clone();
            let is_awaited = notes.any(|(_, note)| self.work_of(note) == Some(*work))
                || others.iter().any(|call| is_of(*work, call));
            let left = match silent.iter().any(|call| is_of(*work, call)) {
                _ if self.broken_off.contains(&Some(*work)) => Left::Nothing,
                _ if is_awaited => Left::Awaited,
                true => Left::Silent,
                false => Left::Nothing,
            };
            assert_eq!(agent.left_by(Some(*work)), left, "it leaves something else");
        }
        if agent.turn().is_some() {
            // It takes along what's about its own work.
            let mut silent = silent.iter();
            assert!(!silent.any(|call| self.works[call] == self.work && found.contains(call)));
            return;
        }
        let is_paused = self.broken_off.contains(&None);
        if is_paused && agent.is_on_hold() {
            // A new prompt may be there that lets it go on.
            return;
        }
        assert_eq!(agent.is_broken_off(None), is_paused);
        let news = news.filter_map(|(_, note)| {
            let ended = note.ended.as_ref().map(|it| it.what.call);
            ended.or(note.silent.filter(|call| silent.contains(call)))
        });
        let all = news.chain(others.iter().copied());
        let goes_on = |call: &ExecutionId| !self.broken_off.contains(&self.works[call]);
        let expected: BTreeSet<ExecutionId> = all.filter(goes_on).collect();
        assert_eq!(found, expected, "it waits for something else");
        assert!(found.is_empty() || !agent.is_done());
    }

    pub fn ends_background(&mut self, call: ExecutionId) {
        assert!(self.ends_wanted.insert(call), "it knows that already");
        // Or the agent has given up on the call before it let go.
        let is_unknown = self.calls[&call].end == Some(CallEnd::Unknown);
        assert!(self.background.contains_key(&call) || is_unknown);
    }

    pub fn host_died(&mut self) {
        // The next one gets to know what everything costs, and says it again.
        self.halted.clear();
        self.running.clear();
        self.ends_wanted.clear();
    }

    /// When everything has calmed down, nothing may be left over.
    pub fn end(&self) {
        assert!(self.turn.is_none());
        assert_eq!(self.background.len(), 0, "something goes on forever");
        for (id, prompt) in &self.accepted {
            let may_wait = match prompt.delivery {
                Delivery::Note => true,
                Delivery::Wake => self.is_broken_off(prompt),
                _ => false,
            };
            assert!(
                may_wait || self.started.contains(id) != self.removed.contains(id),
                "{id} was accepted, but never ran"
            );
        }
        assert!(self.calls.values().all(|call| call.end.is_some()));
        for id in &self.executed {
            assert!(self.calls[id].started);
        }
    }
}

/// How this begins. Long texts may be cut in the middle.
fn first_text(parts: &[Part]) -> Option<String> {
    match parts.first()? {
        Part::Text(text) => Some(text.chars().take(60).collect()),
        Part::Image { .. } => None,
    }
}

fn whom_of(request: &ModelRequest) -> Whom {
    (request.model.clone(), request.effort.clone())
}

/// What the server compares, one line after the other.
fn lines_of(request: &ModelRequest) -> Vec<String> {
    let mut lines = vec![
        request.system.to_string(),
        serde_json::to_string(&*request.tools).unwrap(),
    ];
    let history = request.history.iter();
    lines.extend(history.map(|message| serde_json::to_string(message).unwrap()));
    lines
}

/// Real servers answer 400 to anything else.
fn accepted_by_server(request: &ModelRequest) {
    let first = request.history.first().map(|message| &**message);
    assert!(
        matches!(first, Some(Message::User(_))),
        "starts with {first:?}"
    );
    let last = request.history.last().map(|message| &**message);
    assert!(
        !matches!(last, Some(Message::Assistant(_))),
        "ends with {last:?}"
    );
    let mut open: Vec<&str> = Vec::new();
    for message in &request.history {
        match &**message {
            Message::ToolResult(result) => {
                assert!(!open.is_empty(), "a result without a call");
                assert_eq!(open.remove(0), result.call_id);
                assert!(!result.parts.is_empty());
            }
            Message::User(message) => {
                assert!(open.is_empty(), "a call without a result");
                assert!(!message.parts.is_empty());
            }
            Message::Assistant(reply) => {
                assert!(open.is_empty(), "a call without a result");
                let mut says_something = false;
                for part in &reply.parts {
                    match part {
                        AssistantPart::ToolCall(call) => open.push(&call.id),
                        AssistantPart::Text(text) => says_something |= !text.trim().is_empty(),
                        AssistantPart::Thinking(_) => {}
                    }
                }
                assert!(says_something || !open.is_empty(), "an empty reply");
            }
        }
    }
    assert!(open.is_empty(), "a call without a result");
}

/// A client that follows the events, the way an AHP client does.
#[derive(Default)]
pub struct Client {
    pub turns: Vec<Turn>,
    pub waiting: Vec<Prompt>,
    pub background: Vec<InBackground>,
}

impl Client {
    pub fn hear(&mut self, event: &Event) {
        match event {
            Event::TurnStarted {
                turn,
                at,
                message,
                model,
                extra,
                work,
                waited,
            } => {
                let before = self.waiting.len();
                self.waiting.retain(|prompt| prompt.id != *turn);
                assert_eq!(self.waiting.len() < before, *waited, "waited or not?");
                self.turns.push(Turn {
                    head: TurnHead {
                        id: *turn,
                        message: message.clone(),
                        model: model.model.clone(),
                        effort: model.effort.clone(),
                        extra: extra.clone(),
                        work: *work,
                        started: *at,
                        ended: None,
                        usage: Usage::default(),
                    },
                    items: Vec::new(),
                });
            }
            Event::TurnResumed { turn } => {
                let turn = self.turn(*turn);
                let ended = turn.head.ended.take().map(|ended| ended.end);
                let Some(TurnEnd::Failed(failure)) = ended else {
                    panic!("it can't go on after {ended:?}");
                };
                turn.items.push(Item::Failed(failure));
            }
            Event::TurnEnded { turn, end, took } => {
                let (end, took) = (end.clone(), *took);
                self.turn(*turn).head.ended = Some(Ended { end, took });
            }
            Event::ItemAdded { turn, item } => self.turn(*turn).items.push(item.clone()),
            Event::TextAdded {
                turn,
                part,
                text: more,
            } => {
                let item = self
                    .turn(*turn)
                    .items
                    .iter_mut()
                    .find_map(|item| match item {
                        Item::Text { id, text, .. } | Item::Thinking { id, text, .. }
                            if id == part =>
                        {
                            Some(text)
                        }
                        _ => None,
                    });
                item.expect("text for something unknown").push_str(more);
            }
            Event::PictureAdded {
                turn,
                part,
                picture,
            } => {
                let Some(Item::Text { id, text, pictures }) = self.turn(*turn).items.last_mut()
                else {
                    panic!("only the last text can have a new picture");
                };
                assert_eq!((*id, text.len()), (*part, picture.at));
                pictures.push(picture.clone());
            }
            Event::ThinkingEnded { turn, part, took } => {
                let item = self
                    .turn(*turn)
                    .items
                    .iter_mut()
                    .find_map(|item| match item {
                        Item::Thinking { id, took, .. } if id == part => Some(took),
                        _ => None,
                    });
                *item.expect("thinking that nobody knows") = Some(*took);
            }
            Event::ArgumentsAdded { turn, call, json } => {
                let call = self.call(*turn, *call);
                assert_eq!(call.state, CallState::Writing);
                call.arguments.push_str(json);
            }
            Event::CallChanged { turn, call } => {
                assert_ne!(call.state, CallState::Writing);
                *self.call(*turn, call.id) = call.clone();
            }
            Event::ItemsDropped { turn, parts, calls } => {
                let items = &mut self.turn(*turn).items;
                let before = items.len();
                items.retain(|item| match item {
                    Item::Text { id, .. } | Item::Thinking { id, .. } => !parts.contains(id),
                    Item::Call(call) => !calls.contains(&call.id),
                    _ => true,
                });
                assert_eq!(before - items.len(), parts.len() + calls.len());
            }
            Event::UsageChanged { turn, usage } => self.turn(*turn).head.usage = *usage,
            Event::PromptWaiting(prompt) => {
                match self.waiting.iter_mut().find(|it| it.id == prompt.id) {
                    Some(waiting) => *waiting = prompt.clone(),
                    None => self.waiting.push(prompt.clone()),
                }
            }
            Event::PromptRemoved { id, delivery } => {
                let place = self.waiting.iter().position(|it| it.id == *id);
                let prompt = self.waiting.remove(place.expect("removed twice"));
                assert_eq!(prompt.delivery, *delivery);
            }
            Event::PromptsOrdered(order) => {
                assert_eq!(order.len(), self.waiting.len());
                let place = |prompt: &Prompt| order.iter().position(|id| *id == prompt.id);
                self.waiting.sort_by_key(place);
            }
            // It's up to the client to look what's different.
            Event::BackgroundChanged => {}
            Event::Summarising { .. } | Event::Retrying { .. } | Event::ModelChosen(_) => {}
        }
    }

    fn turn(&mut self, id: PromptId) -> &mut Turn {
        let turn = self.turns.last_mut().expect("no turn has started");
        assert_eq!(turn.head.id, id, "only the newest turn may change");
        turn
    }

    fn call(&mut self, turn: PromptId, id: ExecutionId) -> &mut Call {
        let calls = self
            .turn(turn)
            .items
            .iter_mut()
            .filter_map(|item| match item {
                Item::Call(call) if call.id == id => Some(call),
                _ => None,
            });
        calls.last().expect("nobody knows this call")
    }
}
