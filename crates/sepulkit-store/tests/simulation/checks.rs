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
    blob::BlobId,
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{AssistantMessage, AssistantPart, Author, Message, Part, StopReason, Usage},
    model::{Asked, ModelRequest},
    time::Timestamp,
    tool::Background,
};
use serde_json::Value;

use crate::{
    disk::{ONLY_FOR_PEOPLE, text_of},
    fakes::{HALF_A_SUMMARY, flag, images, is_complete, is_summary, trust, words_of},
    works::Works,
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
    /// Whether its server can also keep something for a short time.
    pub has_short_cache: bool,
    /// The same for the folder.
    pub is_trusted: bool,

    accepted: HashMap<PromptId, Prompt>,
    removed: HashSet<PromptId>,
    started: HashSet<PromptId>,
    turn: Option<PromptId>,
    /// With which right somebody has started or resumed it.
    turn_by: Vec<GrantId>,
    pub works: Works,
    /// These have used up what they may cost.
    halted: HashSet<PromptId>,
    calls: HashMap<ExecutionId, Planned>,
    /// Of the last reply.
    step: Vec<ExecutionId>,
    /// The last reply was a refusal.
    refused: bool,
    /// The reply that a model is writing, and whether it was told to make way.
    writing: Option<(RequestId, bool)>,
    /// The same, also if it can't make way.
    replying: Option<RequestId>,
    /// This host has found out that these servers don't take back what's left of a reply then.
    whole: HashSet<String>,
    /// It thinks so of this one.
    suspected: Option<String>,
    /// Something was wrong with the last request, or its model has refused again.
    was_rejected: bool,
    /// The replies that have made way since the last complete one.
    finished: Vec<Finished>,
    /// Images and recordings that a server has rejected.
    minded: HashSet<String>,
    /// Every call that a tool has really run.
    executed: HashSet<ExecutionId>,
    running: HashMap<ExecutionId, bool>,
    /// These can take their time, because they were told to stop or to let go.
    were_told: HashSet<ExecutionId>,
    detached: HashSet<ExecutionId>,
    background: HashMap<ExecutionId, Background>,
    /// In which turn each of them has started.
    turns_of_background: HashMap<ExecutionId, PromptId>,
    /// What this host was told to end there.
    ends_wanted: HashSet<ExecutionId>,
    ended_in_background: HashSet<ExecutionId>,
    /// The agent was told that they do nothing.
    silent: HashSet<ExecutionId>,
    /// This has just ended, so the agent has to hear it, unless it may know that already.
    untold: Option<(ExecutionId, bool)>,
    /// When the notes were saved that may start a turn.
    wakes: HashMap<PromptId, Timestamp>,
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
    /// The one that came once more, only to stay there, and how often.
    kept: Option<(RequestId, usize)>,
    /// Which one that was, as long as nobody knows what has come of it.
    is_open: Option<RequestId>,
    /// It has failed or found nothing. So it doesn't come again.
    has_failed: bool,
    /// The server doesn't take such a request, so it never comes again.
    is_refused: bool,
    /// The turns that may need them.
    kept_for: HashMap<RequestId, Vec<PromptId>>,
    /// Somebody wants the turn to end.
    is_stopping: bool,
    /// Nobody but agents and automations has written anything so far.
    is_delegated: Option<bool>,
    /// So the server doesn't have to keep this stretch for long.
    is_short: bool,
    /// What the next request has to contain.
    expected: Vec<String>,
    /// Everything that the user has said, in this order.
    said: Vec<Said>,
    /// How many of these a model has answered.
    heard: usize,
    /// How the images and recordings of the conversation are called.
    images: HashSet<String>,
    /// A server has refused a request with so many bytes, so every later one has fewer.
    refused_bytes: Option<u64>,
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
    /// The same for images and recordings.
    pub images_found_again: usize,
    /// Prompts that were cut in a request, and those that weren't in there. Both say how to see them.
    pub prompts_cut: usize,
    pub prompts_missing: usize,
    /// Conversations that got smaller only because of their images and recordings.
    pub lighter: usize,
    /// Requests that had more bytes than a server takes. It hadn't said that before.
    pub too_large: usize,
    /// Conversations that got smaller because of a long break.
    pub breaks: usize,
    /// Requests that only kept a conversation in the cache.
    pub kept: usize,
    /// How often somebody asked something after that.
    pub came_back: usize,
    /// Those that came while a model was still replying, and while something else took its time.
    pub kept_while_writing: usize,
    pub kept_at_work: usize,
    /// The same, but the turn was over, and the agent was going to go on by itself.
    pub kept_while_waiting: usize,
    /// Requests in conversations where the model or the effort has changed.
    pub changed: usize,
    pub failed_requests: usize,
    pub stopped: usize,
    /// Stopped by a limit of what they may cost.
    pub halted: usize,
    pub failed_turns: usize,
    pub repairs: usize,
    pub steered: usize,
    /// Calls that didn't run because a new prompt came first.
    pub overtaken: usize,
    /// Some of them were waiting for an approval.
    pub unanswered: usize,
    pub refused: usize,
    pub refused_again: usize,
    /// Replies that have ended early for a new prompt.
    pub made_way: usize,
    /// Some of them although the prompt was taken back.
    pub for_nothing: usize,
    /// The model didn't want to go on from what was finished, or its server didn't take it.
    pub without_thought: usize,
    /// They came after another one, without a complete reply in between.
    pub in_a_row: usize,
    /// Requests that say in words what the last model was thinking.
    pub thoughts_told: usize,
    /// Requests that were rejected, maybe because of an image or a recording.
    pub without_files: usize,
    pub of_another: usize,
    /// How often a command has asked a model something itself.
    pub spent: usize,
    /// Some of them when no turn was running any more.
    pub spent_later: usize,
    /// Some of them while another turn was running, which has nothing to do with it.
    pub spent_beside: usize,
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
    /// Turns about which a host has said more after their end.
    pub late: usize,
}

#[derive(Clone)]
struct Sent {
    /// What it was called the first time.
    id: RequestId,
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
    request: RequestId,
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
        self.images_found_again += more.images_found_again;
        self.prompts_cut += more.prompts_cut;
        self.prompts_missing += more.prompts_missing;
        self.lighter += more.lighter;
        self.too_large += more.too_large;
        self.breaks += more.breaks;
        self.kept += more.kept;
        self.came_back += more.came_back;
        self.kept_at_work += more.kept_at_work;
        self.kept_while_waiting += more.kept_while_waiting;
        self.kept_while_writing += more.kept_while_writing;
        self.changed += more.changed;
        self.failed_requests += more.failed_requests;
        self.stopped += more.stopped;
        self.halted += more.halted;
        self.failed_turns += more.failed_turns;
        self.repairs += more.repairs;
        self.steered += more.steered;
        self.overtaken += more.overtaken;
        self.unanswered += more.unanswered;
        self.refused += more.refused;
        self.refused_again += more.refused_again;
        self.made_way += more.made_way;
        self.for_nothing += more.for_nothing;
        self.without_thought += more.without_thought;
        self.in_a_row += more.in_a_row;
        self.thoughts_told += more.thoughts_told;
        self.without_files += more.without_files;
        self.of_another += more.of_another;
        self.spent += more.spent;
        self.spent_later += more.spent_later;
        self.spent_beside += more.spent_beside;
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
        self.late += more.late;
    }
}

impl Checks {
    /// Everything that was saved since the last time.
    pub fn saved(&mut self, entries: &[Entry], now: Time) {
        for entry in entries {
            self.background(entry);
            self.record(&entry.record, now);
            self.works.saved(&entry.record);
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
                let turn = self.turn.expect("no turn has this call");
                self.turns_of_background.insert(ended.call, turn);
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
                let is_new = !self.accepted.contains_key(&prompt.id);
                if prompt.silent.is_none() && prompt.delivery == Delivery::Wake {
                    // The ID of this one doesn't say when that was, so it doesn't wait for others.
                    self.wakes.insert(prompt.id, Timestamp(0));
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
                let is_woken = self.accepted[turn].delivery == Delivery::Wake;
                self.counts.apart += usize::from(is_woken && work.is_some());
                if is_woken {
                    let waited = entry.at.since(self.wakes[turn]);
                    let is_enough = waited >= Limits::default().gather;
                    assert!(
                        is_enough || self.clock_was_set,
                        "nothing else can come along"
                    );
                    let is_over = self.works.is_broken_off(*work);
                    assert!(!is_over, "it was stopped or has failed");
                    self.counts.woken += 1;
                }
                let is_beside = self.works.has_broken_off_others(*work);
                self.counts.beside += usize::from(is_beside);
            }
            Record::TurnResumed { .. } => {
                let work = self.works.of_turn();
                self.halted.retain(|halted| Some(*halted) != work);
            }
            Record::StopWanted { goes_on, .. } => {
                assert!(!goes_on || self.lost.is_some(), "the user has stopped it");
                self.is_stopping = true;
            }
            _ => {}
        }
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
                if !prompt.delivery.is_note() {
                    let is_from_user = prompt.work.is_none() && !prompt.from_agent;
                    let was_delegated = self.is_delegated.unwrap_or(true);
                    self.is_delegated = Some(was_delegated && !is_from_user);
                }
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
                if let (Author::User, Some(Part::Text(text))) =
                    (message.author, message.parts.first())
                {
                    self.said.push(Said::new(*turn, text));
                }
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
                self.is_stopping = false;
                (self.writing, self.replying) = (None, None);
                if matches!(end, TurnEnd::Failed(it) if it.kind == FailureKind::Rejected) {
                    self.suspected = None;
                    self.was_rejected = true;
                }
                self.all_calls_have_ended();
                let is_stop = matches!(end, TurnEnd::Stopped | TurnEnd::TakenBack);
                assert!(is_stop || !self.has_lost_turn());
                match end {
                    TurnEnd::Stopped | TurnEnd::TakenBack => self.counts.stopped += 1,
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
                if *why == NoteReason::LastThought {
                    self.lose_originals();
                }
                if let Some(prompt) = prompt {
                    self.starts(*prompt);
                }
                self.expected.extend(first_text(&message.parts));
            }
            Record::StretchStarted(stretch) => {
                self.all_calls_have_ended();
                self.lose_originals();
                let line = |message| serde_json::to_string(message).unwrap();
                let lines: HashSet<String> = stretch.history.iter().map(line).collect();
                let is_there = |it: &Finished| lines.contains(&it.without_original);
                // The rest is in the summary then.
                let gets_smaller = matches!(
                    stretch.why,
                    StretchReason::Full | StretchReason::TooLong | StretchReason::Break
                );
                let are_all_there = gets_smaller || self.finished.iter().all(is_there);
                assert!(are_all_there, "something finished is lost");
                self.finished.retain(is_there);
                if stretch.why == StretchReason::Break {
                    let is_real = self.clock_was_set || self.is_after_break(&self.model, now);
                    assert!(is_real, "there was no long break");
                    self.counts.breaks += 1;
                }
                if stretch.why == StretchReason::Repair {
                    assert!(self.was_rejected, "nothing was wrong with the last request");
                    self.counts.repairs += 1;
                }
                // If the session has only moved, the turn hasn't gone on yet.
                self.was_rejected &= self.turn.is_none();
                self.counts.new_trust += usize::from(stretch.why == StretchReason::NewTrust);
                self.is_short = self.is_delegated == Some(true) && self.has_short_cache;
                assert_eq!(stretch.short_cache, self.is_short, "who comes back to it?");
                self.stretches += 1;
                self.began = now;
                self.whom.clear();
                self.replies.clear();
                self.last_asked.clear();
                self.counts.stretches += 1;
                self.counts.summaries += usize::from(stretch.summary.is_some());
                let others = stretch.cleared_images + stretch.cleared_recordings;
                let is_lighter = others > 0 && stretch.cleared == 0;
                self.counts.lighter += usize::from(is_lighter);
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
                self.was_rejected = false;
                let made_way = reply.stop.is_made_way();
                self.is_ending = calls.is_empty() && !made_way;
                self.refused = reply.stop == StopReason::Refusal;
                match self.refused {
                    true => {
                        let new = self.said[self.heard..].iter_mut();
                        new.for_each(|said| said.was_refused = true);
                    }
                    false if leaves_something(reply) => self.heard = self.said.len(),
                    false => {}
                }
                if made_way {
                    self.counts.made_way += 1;
                    self.counts.for_nothing += usize::from(!self.works.is_steered());
                    if is_kept(reply) {
                        self.finished.push(Finished::new(reply));
                    }
                    self.counts.in_a_row += usize::from(self.finished.len() > 1);
                }
                let suspected = self.suspected.take();
                self.whole.extend(suspected.filter(|it| *it == reply.model));
                let planned = reply.parts.iter().filter_map(|part| match part {
                    AssistantPart::ToolCall(call) => Some(call),
                    _ => None,
                });
                self.step.clone_from(calls);
                assert_eq!(planned.clone().count(), calls.len());
                for (call, id) in planned.zip(calls) {
                    let planned = Planned {
                        request: *request,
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
            Record::Spent { call, turn, .. } => {
                let call = call.filter(|call| self.background.contains_key(call));
                let own = call.map(|call| self.turns_of_background[&call]);
                let earlier = own.filter(|own| self.turn != Some(*own));
                assert_eq!(*turn, earlier, "somebody else pays for it");
                self.counts.spent += 1;
                self.counts.spent_later += usize::from(self.turn.is_none());
                self.counts.spent_beside += usize::from(turn.is_some() && self.turn.is_some());
            }
            Record::RequestFailed {
                failure,
                bytes,
                without_files,
                of_another,
                ..
            } => {
                (self.writing, self.replying) = (None, None);
                self.counts.failed_requests += 1;
                let is_too_large = failure.kind == FailureKind::TooManyBytes;
                assert_eq!(is_too_large && !of_another, bytes.is_some());
                if let Some(bytes) = bytes {
                    self.counts.too_large += 1;
                    self.refused_bytes.get_or_insert(*bytes);
                }
                if *of_another {
                    let is_rejected = failure.kind == FailureKind::Rejected;
                    self.suspected.take_if(|_| is_rejected);
                    self.counts.of_another += 1;
                } else if *without_files {
                    assert_eq!(failure.kind, FailureKind::Rejected);
                    self.counts.without_files += 1;
                    self.lose_files();
                    self.suspected = None;
                } else if failure.kind == FailureKind::Rejected {
                    let is_about_finished = self.may_be_about_finished();
                    let asked = self.whom.last().map(|asked| asked.0.clone());
                    let suspected = self.suspected.take();
                    // That's what the server says. If only the model has refused, the loop says it, and
                    // then its server had nothing against the request.
                    if failure.message == "Rejected" {
                        self.suspected = asked.filter(|_| is_about_finished);
                    } else {
                        let is_it = |suspected: &String| Some(suspected) == asked.as_ref();
                        self.whole.extend(suspected.filter(is_it));
                    }
                    if is_about_finished {
                        self.counts.without_thought += 1;
                        self.lose_originals();
                    } else if failure.message != "Rejected" {
                        self.was_rejected = true;
                        self.counts.refused_again += 1;
                    }
                }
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
                assert!(!self.works.is_steered(), "a new prompt has to come first");
                let call = self.open_call(*call);
                assert!(!call.started, "started twice");
                assert!(call.approved || !call.asked, "started without approval");
                call.started = true;
                let by = call.approved_by;
                assert!(!self.is_lost(by), "a lost device has approved it");
                assert!(!self.has_lost_turn(), "the agent works for a lost device");
            }
            Record::CallEnded(ended) => {
                let is_overtaken = ended.end == CallEnd::Skipped && self.works.is_steered();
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
                let images = ended.parts.iter().filter_map(Part::blob);
                self.images.extend(images.map(|image| image.0[..8].into()));
                if let (CallEnd::Denied, Some(Part::Text(text))) = (ended.end, ended.parts.first())
                    && let Some(start) = text.find("Don't do ")
                {
                    let turn = self.turn.expect("no turn has this call");
                    self.said.push(Said::new(turn, &text[start..]));
                }
                // What a model refuses may go out, together with its answer.
                if !self.refused {
                    self.expected.extend(first_text(&ended.parts));
                }
            }
            Record::CutShort { request, reply, .. } => self.has_answered(*request, reply),
            Record::Refreshing { request, again } => {
                let before = self.kept.filter(|(last, _)| last == again);
                assert!(
                    before.is_none() || self.is_open.is_none(),
                    "it's sent twice"
                );
                let times = before.map_or(0, |(_, times)| times);
                self.has_failed &= before.is_some();
                self.kept = Some((*again, times + 1));
                self.is_open = Some(*request);
            }
            Record::Refreshed {
                request,
                turn,
                usage,
                failure,
            } => {
                let is_right = match self.kept_for.get(request) {
                    Some(turns) => turn.is_some_and(|turn| turns.contains(&turn)),
                    None => turn.is_none(),
                };
                assert!(is_right, "somebody else pays for it");
                self.counts.kept += 1;
                let is_last = self.is_open.take_if(|open| open == request).is_some();
                self.has_failed |= is_last && usage.is_none_or(|usage| usage.cache_read == 0);
                self.is_refused |= *failure == Some(FailureKind::Rejected);
                if usage.is_some() {
                    let Sent { id, at, .. } = self.sent[request];
                    // It contains everything that was answered before.
                    for sent in self.sent.get_mut(&id).into_iter().chain(&mut self.answered) {
                        sent.at = sent.at.max(at);
                    }
                }
            }
            Record::ModelChosen(choice) => {
                self.model.clone_from(&choice.model);
                self.has_short_cache = choice.short_cache_minutes.is_some();
            }
            Record::Asked { .. } => assert!(self.turn.is_some()),
            Record::Changed(changed) => self.counts.late += usize::from(changed.is_late),
            Record::PromptsOrdered { .. }
            | Record::StopWanted { .. }
            | Record::BackgroundEnded { .. } => {}
        }
    }

    fn is_lost(&self, by: Option<GrantId>) -> bool {
        by.is_some() && by == self.lost
    }

    /// Whether the agent does what a lost device wants.
    fn has_lost_turn(&self) -> bool {
        self.lost.is_some_and(|lost| self.turn_by.contains(&lost))
    }

    fn has_answered(&mut self, request: RequestId, reply: &AssistantMessage) {
        (self.writing, self.replying) = (None, None);
        self.answered = self.sent.get(&request).cloned();
        if is_kept(reply) && is_complete(&reply.stop) {
            self.finished.clear();
        }
        if let Some(last) = self.answered.as_ref().filter(|_| is_kept(reply)) {
            // Two of the lines aren't messages.
            self.replies.push((last.lines.len() - 2, last.whom.clone()));
        }
    }

    /// The last request didn't work, maybe because of a reply in it that has made way.
    fn may_be_about_finished(&self) -> bool {
        let family = |model: &str| model.split('-').next().map(str::to_owned);
        let asked = self.whom.last().and_then(|whom| family(&whom.0));
        let mut finished = self.finished.iter();
        finished.any(|it| it.has_original && family(&it.model) == asked)
    }

    /// From now on, models only get what people can read of the replies that have made way.
    fn lose_originals(&mut self) {
        for finished in &mut self.finished {
            finished.has_original = false;
            let requests = self.last_request.iter_mut();
            for line in requests.flat_map(|(_, lines)| lines) {
                if *line == finished.line {
                    line.clone_from(&finished.without_original);
                }
            }
        }
    }

    /// The last request was rejected. From now on, models get it without the images and recordings that this
    /// one has never answered to.
    fn lose_files(&mut self) {
        let asked = &self.whom.last().expect("nobody was asked").0;
        let (_, lines) = self.last_request.as_mut().expect("nothing was sent");
        let read = |line: &String| serde_json::from_str::<Message>(line);
        let is_own = |line: &String| matches!(read(line), Ok(Message::Assistant(reply)) if reply.model == *asked);
        let taken = lines.iter().rposition(is_own).map_or(0, |last| last + 1);
        let before = self.minded.len();
        for line in &mut lines[taken..] {
            let Ok(mut message) = read(line) else {
                continue;
            };
            let Some(parts) = message.parts_mut() else {
                continue;
            };
            let files = parts.iter().filter_map(Part::blob);
            let files: Vec<String> = files.map(|blob| blob.0.clone()).collect();
            if !files.is_empty() {
                parts.retain(|part| part.blob().is_none());
                *line = serde_json::to_string(&message).unwrap();
                self.minded.extend(files);
            }
        }
        assert!(self.minded.len() > before, "that wasn't the reason");
    }

    pub fn drops_reply(&mut self, id: RequestId) {
        self.writing.take_if(|(writing, _)| *writing == id);
        self.replying.take_if(|replying| *replying == id);
    }

    /// A reply has to know at once whether somebody has something new to say.
    pub fn tells_reply(&mut self, id: RequestId, is_wanted: bool) {
        let (writing, was_wanted) = self.writing.as_mut().expect("nobody writes anything");
        assert_eq!((*writing, *was_wanted), (id, !is_wanted), "it knows that");
        *was_wanted = is_wanted;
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
        assert_eq!(request.short_cache, self.is_short);
        let running = self.replying.map(|id| self.sent[&id].clone());
        assert!(running.is_none() || self.is_short, "it isn't at rest");
        self.counts.kept_while_writing += usize::from(running.is_some());
        let count = match self.turn {
            Some(_) => &mut self.counts.kept_at_work,
            None => &mut self.counts.kept_while_waiting,
        };
        *count += usize::from(running.is_none() && self.is_short);
        let last = running.or_else(|| self.answered.clone());
        let last = last.expect("nobody has answered yet");
        let is_same = last.stretch == self.stretches
            && last.whom == whom_of(request)
            && last.asked == request.asked
            && last.lines == lines_of(request);
        assert!(is_same, "the server doesn't know this one");
        let (again, times) = self.kept.expect("that wasn't saved");
        assert_eq!((again, self.is_open), (last.id, Some(id)));
        let (lasts, most) = match self.is_short {
            true => (5 * 60_000, 3),
            false => (HOUR, 4),
        };
        let is_late = !self.clock_was_set && now - last.at >= lasts;
        assert!(!is_late, "the server has forgotten it");
        assert!(times <= most, "it doesn't pay off any more");
        assert!(!self.has_failed && !self.is_refused, "it didn't work");
        if self.is_short {
            let goes_on = |work: Option<PromptId>| work.is_none_or(|it| !self.halted.contains(&it));
            let turns: Vec<PromptId> = match self.turn {
                Some(turn) => {
                    let is_it = !self.is_stopping && goes_on(self.works.of_turn());
                    is_it.then_some(turn).into_iter().collect()
                }
                // The agent may also wait for a task.
                None => {
                    let has_heard = |call: &ExecutionId| {
                        let mut notes = self.accepted.values();
                        let about = notes.find(|note| note.silent == Some(*call));
                        about.is_none_or(|note| self.started.contains(&note.id))
                    };
                    let is_awaited = |call: &&ExecutionId| {
                        let work = self.works.of_task(**call);
                        let is_silent = self.silent.contains(*call) && has_heard(call);
                        goes_on(work) && !self.works.is_broken_off(work) && !is_silent
                    };
                    let tasks = self.background.iter();
                    let tasks = tasks.filter(|(_, kind)| **kind == Background::Task);
                    let tasks = tasks.map(|(call, _)| call).filter(is_awaited);
                    tasks.map(|call| self.turns_of_background[call]).collect()
                }
            };
            assert!(!turns.is_empty(), "nobody comes back to it");
            self.kept_for.insert(id, turns);
        }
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

    /// How large it is, in tokens and in bytes.
    pub fn request(
        &mut self,
        id: RequestId,
        request: &ModelRequest,
        now: Time,
        (tokens, bytes): (u64, u64),
    ) {
        assert!(self.turn.is_some(), "a request without a turn");
        assert!(!self.has_lost_turn(), "the agent works for a lost device");
        let work = self.works.of_turn();
        let is_halted = work.is_some_and(|work| self.halted.contains(&work));
        assert!(!is_halted, "it costs more than it may");
        self.all_calls_have_ended();
        if images(request).next().is_some() {
            let most = self.refused_bytes.unwrap_or(u64::MAX);
            assert!(bytes < most, "{bytes} bytes were too many before");
        }
        accepted_by_server(request);
        assert_eq!(request.short_cache, self.is_short, "it can't find the rest");
        let files = request.history.iter().flat_map(|message| message.parts());
        let mut files = files.filter_map(Part::blob);
        let is_minded = |file: &BlobId| self.minded.contains(&file.0);
        assert!(
            !files.any(is_minded),
            "it still gets what its server didn't take"
        );
        let lines = lines_of(request);
        let sent = Sent {
            id,
            at: now,
            stretch: self.stretches,
            whom: whom_of(request),
            asked: request.asked.clone(),
            lines: lines.clone(),
        };
        self.sent.insert(id, sent);
        let is_expensive = !self.clock_was_set && self.is_after_break(&request.model, now);
        self.replying = (!is_summary(request)).then_some(id);
        let mut whole = self.whole.iter().chain(&self.suspected);
        if !is_summary(request) && !whole.any(|model| *model == request.model) {
            self.writing = Some((id, false));
        }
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
        self.leads_to_prompts(&lines);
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
            // If one of the models can't hear, each of them gets something else for a recording.
            let is_same =
                |(new, old): (&String, &String)| new == old || is_the_same_unheard(new, old);
            let are_same = before.len() <= lines.len() && lines.iter().zip(before).all(is_same);
            assert!(are_same, "what was sent has changed");
        }
        let mut are_told = false;
        for finished in &self.finished {
            are_told |= finished.check(&lines, &request.model);
        }
        self.counts.thoughts_told += usize::from(are_told);
        let everything = lines.join("\n");
        assert!(!everything.contains(HALF_A_SUMMARY));
        assert!(!everything.contains(ONLY_FOR_PEOPLE));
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
                for command in ["run `sepulkit image ", "run `sepulkit ask --attach "] {
                    if let Some((_, id)) = text.split_once(command) {
                        assert!(self.images.contains(&id[..8]), "{text}");
                        self.counts.images_found_again += 1;
                    }
                }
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

    /// Everything that the user has said is still there, or something says how to see it.
    fn leads_to_prompts(&mut self, lines: &[String]) {
        let missing = lines.iter().find_map(|line| {
            let (_, note) = line.split_once("[Before the user's next prompt")?;
            let (_, command) = note.split_once("run `sepulkit said ")?;
            let turns = command.split('`').next()?;
            let (first, last) = turns.split_once("..").unwrap_or((turns, turns));
            let first = self.said.iter().position(|said| said.is_in(first));
            let last = self.said.iter().rposition(|said| said.is_in(last));
            Some(first.expect("nobody has said that")..=last.expect("nobody has said that"))
        });
        for (place, said) in self.said.iter().enumerate() {
            if lines.iter().any(|line| line.contains(&said.text)) {
                continue;
            } else if lines.iter().any(|line| said.is_cut_in(line)) {
                self.counts.prompts_cut += 1;
            } else if missing.as_ref().is_some_and(|it| it.contains(&place)) {
                self.counts.prompts_missing += 1;
            } else {
                assert!(said.was_refused, "nothing leads to \"{}\"", said.start());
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
        assert_eq!(work.request, call.request);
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
        assert_eq!((&work.tool, work.request), (&call.tool, call.request));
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

    /// If somebody has something new to say, nobody just waits for what's still running, or for what the
    /// model is writing.
    pub fn makes_way(&self) {
        let is_steered = self.works.is_steered();
        let mut running = self.running.keys();
        assert!(!is_steered || running.all(|call| self.were_told.contains(call)));
        if let Some((_, is_wanted)) = self.writing {
            assert_eq!(is_wanted, is_steered, "the reply doesn't know it");
        }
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
        let works = &self.works;
        for work in works.others().map(Some) {
            let is_of = |call: &ExecutionId| works.of_task(*call) == work;
            let mut notes = news.clone();
            let is_awaited =
                notes.any(|(_, note)| works.of_prompt(note) == work) || others.iter().any(is_of);
            let is_broken_off = works.is_broken_off(work);
            let left = match silent.iter().any(is_of) {
                _ if is_broken_off => Left::Nothing,
                _ if is_awaited => Left::Awaited,
                true => Left::Silent,
                false => Left::Nothing,
            };
            assert_eq!(agent.left_by(work), left, "it leaves something else");
            assert_eq!(agent.is_broken_off(work), is_broken_off);
        }
        assert_eq!(agent.is_broken_off(None), works.is_broken_off(None));
        if let Some(work) = agent.work_of_turn() {
            assert_eq!(work, works.of_turn(), "somebody else's turn");
            // It takes along what's about its own work.
            let mut silent = silent.iter();
            assert!(!silent.any(|call| works.of_task(*call) == work && found.contains(call)));
            return;
        }
        let news = news.filter_map(|(_, note)| {
            let ended = note.ended.as_ref().map(|it| it.what.call);
            ended.or(note.silent.filter(|call| silent.contains(call)))
        });
        let all = news.chain(others.iter().copied());
        let goes_on = |call: &ExecutionId| !works.is_broken_off(works.of_task(*call));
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
        (self.writing, self.replying) = (None, None);
        self.whole.clear();
        self.suspected = None;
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
                Delivery::Wake => self.works.is_broken_off(self.works.of_prompt(prompt)),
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
        Part::Image { .. } | Part::File { .. } => None,
    }
}

/// Whether this reply is in the next requests. Nobody can take a thought for an answer.
fn leaves_something(reply: &AssistantMessage) -> bool {
    let has_content = reply.parts.iter().any(|part| match part {
        AssistantPart::Text(text) => !text.trim().is_empty(),
        AssistantPart::ToolCall(_) => true,
        AssistantPart::Thinking(_) => false,
    });
    has_content || reply.stop.is_made_way() && reply.native.is_some()
}

/// A prompt, or what the user has said when they didn't allow a call.
struct Said {
    turn: PromptId,
    text: String,
    /// By a model. Then it may be gone.
    was_refused: bool,
}

impl Said {
    fn new(turn: PromptId, text: &str) -> Self {
        Self {
            turn,
            text: text.into(),
            was_refused: false,
        }
    }

    /// Whether this is the end of the ID of its turn.
    fn is_in(&self, turn: &str) -> bool {
        self.turn.to_string().ends_with(turn)
    }

    fn start(&self) -> &str {
        &self.text[..self.text.len().min(60)]
    }

    fn is_cut_in(&self, line: &str) -> bool {
        let command = line.split_once(" left out. To read it, run `sepulkit said ");
        let turn = command.and_then(|(_, command)| command.split('`').next());
        line.contains(self.start()) && turn.is_some_and(|turn| self.is_in(turn))
    }
}

/// What was finished when a reply had to make way.
struct Finished {
    /// As it is in a request.
    line: String,
    without_original: String,
    model: String,
    /// How the first of its thoughts begins, as far as people can read it.
    thought: Option<String>,
    /// Models still get it as it came. Only then, they get its thoughts, too.
    has_original: bool,
}

impl Finished {
    fn new(reply: &AssistantMessage) -> Self {
        let line = |reply| serde_json::to_string(&Message::Assistant(reply)).unwrap();
        let mut thoughts = reply.parts.iter().filter_map(|part| match part {
            AssistantPart::Thinking(text) if reply.native.is_some() => Some(text.trim()),
            _ => None,
        });
        let first = thoughts.find(|text| !text.is_empty());
        Self {
            line: line(reply.clone()),
            without_original: line(AssistantMessage {
                native: None,
                ..reply.clone()
            }),
            model: reply.model.clone(),
            thought: first.map(|it| it.chars().take(60).collect()),
            has_original: reply.native.is_some(),
        }
    }

    /// Whoever is asked next gets all of it, either as it came or in words, but not both. Returns whether
    /// it's in words.
    fn check(&self, lines: &[String], model: &str) -> bool {
        let is_told = |line: &&String| {
            let Ok(Message::User(message)) = serde_json::from_str(line) else {
                return false;
            };
            let [Part::Text(text)] = &message.parts[..] else {
                return false;
            };
            // A fresh stretch cuts long ones in the middle.
            let is_cut = text.contains("left out to save space");
            let is_it = |thought: &String| is_cut || text.contains(thought);
            text.starts_with("Your last thoughts before") && self.thought.iter().all(is_it)
        };
        let is_it = |line: &String| *line == self.line || *line == self.without_original;
        // The ones before that are about others.
        let start = lines.iter().rposition(is_it).map_or(2, |place| place + 1);
        let told = lines[start..].iter().filter(is_told).count();
        if self.has_original {
            assert!(lines.contains(&self.line), "something finished is lost");
            assert_eq!(told, 0, "it's there twice");
            let can_read = self.model == model || self.thought.is_none();
            assert!(can_read, "this model can't read it");
            return false;
        }
        let is_missing = self.thought.is_some();
        assert!(told >= usize::from(is_missing), "its thoughts are lost");
        is_missing
    }
}
/// Whether models get this reply back. A thought alone only counts if it's all that there was time for.
fn is_kept(reply: &AssistantMessage) -> bool {
    let says_something = reply.parts.iter().any(|part| match part {
        AssistantPart::Text(text) => !text.trim().is_empty(),
        AssistantPart::ToolCall(_) => true,
        AssistantPart::Thinking(_) => false,
    });
    says_something || (reply.stop.is_made_way() && reply.native.is_some())
}

fn whom_of(request: &ModelRequest) -> Whom {
    (request.model.clone(), request.effort.clone())
}

/// Whether they only differ because one of the models can't hear.
fn is_the_same_unheard(one: &str, other: &str) -> bool {
    unheard(one).is_some_and(|one| unheard(other) == Some(one))
}

/// The same line for models that can hear and for those that can't. `None` if it can't have a recording.
fn unheard(line: &str) -> Option<String> {
    let mut message: Message = serde_json::from_str(line).ok()?;
    for part in message.parts_mut()? {
        let is_told = matches!(part, Part::Text(text) if text.starts_with("[A recording, "));
        if is_told || part.is_recording() {
            *part = Part::Text("(a recording)".into());
        }
    }
    serde_json::to_string(&message).ok()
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
    // Without its original, nothing is left of a thought. So a provider leaves out such a reply.
    let is_left_out = |message: &Message| match message {
        Message::Assistant(reply) => reply.stop.is_made_way() && !is_kept(reply),
        _ => false,
    };
    let history = request.history.iter().map(|message| &**message);
    let history: Vec<&Message> = history.filter(|it| !is_left_out(it)).collect();
    let first = history.first();
    assert!(
        matches!(first, Some(Message::User(_))),
        "starts with {first:?}"
    );
    let last = history.last();
    assert!(
        !matches!(last, Some(Message::Assistant(_))),
        "ends with {last:?}"
    );
    let mut open: Vec<&str> = Vec::new();
    for message in history {
        match message {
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
                let calls = reply.parts.iter().filter_map(|part| match part {
                    AssistantPart::ToolCall(call) => Some(call.id.as_str()),
                    _ => None,
                });
                open.extend(calls);
                assert!(is_kept(reply), "an empty reply");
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
                goes_on_from: _,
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
