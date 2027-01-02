//! What happens next in a session.
//!
//! Every input first changes the state ([`Agent::take`]), then [`Agent::advance`] does whatever
//! is possible now. That part only looks at the state, never at the input. So an agent that was
//! restored in the middle of anything goes on by itself.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt, iter,
    path::Path,
    sync::Arc,
    time::Duration,
};

use serde_json::Value;

use super::{
    ContextUse, Setup, Status, Trust, bytes,
    context::{self, Plan, Telling, Whole, Written},
    ids::{Ids, time_of},
    input::{
        BackgroundEnd, Decision, Delivery, Input, ModelChoice, Prompt, Refusal, Stopped, Taken,
    },
    keep,
    output::{Action, Event, Matter, Moment, Output, Step, Work},
    record::{
        CallEnd, CallEnded, Entry, Failure, FailureKind, LeftOut, NoteReason, Record, Stretch,
        TurnEnd,
    },
    reply::{Draft, Settled},
    state::{
        About, Answered, EndsEarly, InBackground, KnownPrompt, Left, Phase, PlannedCall,
        RunningTurn, State, ends_early, made_way, tool_calls,
    },
    turn::{Call, CallState, Item},
    words,
};
use crate::{
    blob::SizeOf,
    id::{ExecutionId, GrantId, PromptId, RequestId, SessionId},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, Picture, StopReason, ToolCall,
        Usage, UserMessage,
    },
    model::{Asked, Expected, ModelError, ModelErrorKind, ModelRequest, ReplyEvent},
    time::Timestamp,
    tool::{Background, CallCheck, Instructions, ToolOutcome, ToolSpec},
};

/// How often the context gets smaller because the server says it's too long.
const MOST_SQUEEZES: u32 = 4;
/// How many replies in a row may [end too early](EndsEarly).
const MOST_CUT_OFF: u32 = 3;
/// How often a turn goes on because [somebody else](Action::Consult) says so when it's about to
/// complete.
pub const MOST_REMINDERS: u32 = 3;
/// Tools that change a file, and those that may try the change out. Models write both in one reply.
const CHANGES: [&str; 2] = ["edit", "write"];
const COMMANDS: [&str; 2] = ["shell", "ext"];
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// If the clock is set back by more than this, waits are over.
const CLOCK_TOLERANCE: Duration = Duration::from_secs(60);

/// The loop of one session. See the [module documentation](super).
#[derive(Debug)]
pub struct Agent {
    session: SessionId,
    setup: Setup,
    ids: Ids,
    /// Follows from the records.
    state: State,
    /// What this process is doing at the moment. A crash ends it.
    live: Live,
}

#[derive(Debug, Default)]
struct Live {
    held: bool,
    /// What the user trusted when the host first said so, see [`Agent::trust_before`].
    first_trust: Trust,
    /// See [`Agent::consults`].
    consults: bool,
    consulting: Option<RequestId>,
    /// See [`Agent::keeps_cache`].
    keeps_cache: bool,
    /// See [`Agent::knows_sizes`].
    sizes: Sizes,
    /// See [`Input::AllowAll`]. The inner one is the right with which somebody has said that.
    allows_all: Option<Option<GrantId>>,
    refreshing: Option<Refreshing>,
    asking: Option<Asking>,
    /// What a model has written about the beginning of the conversation. If that gets lost, it writes it again.
    telling: Option<Telling>,
    /// Models whose server doesn't take back a reply that has made way. So theirs always come to their
    /// end.
    whole: HashSet<String>,
    /// The server of this one has just rejected a request with such a reply. If it takes the same request
    /// without that, that was the reason.
    suspected: Option<String>,
    work: HashMap<ExecutionId, Progress>,
    /// Which works have to end, and why. See [`Input::Halt`].
    halted: BTreeMap<PromptId, String>,
    /// What has to end in the background, and why.
    stopping: HashMap<ExecutionId, Stopped>,
    /// What the next host looks after by now, see [`Input::BackgroundMoved`].
    moved: HashSet<ExecutionId>,
    /// When the host wakes us.
    wake: Option<Timestamp>,
}

/// See [`Action::Refresh`].
#[derive(Debug)]
struct Refreshing {
    id: RequestId,
    /// See [`Record::Refreshed`]. The second one is its work.
    turn: Option<(PromptId, Option<PromptId>)>,
}

struct Sizes(Arc<SizeOf>);

impl Default for Sizes {
    fn default() -> Self {
        Self(Arc::new(|_| None))
    }
}

impl fmt::Debug for Sizes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sizes")
    }
}

#[derive(Debug)]
struct Asking {
    purpose: Purpose,
    /// Who gets it. The user may choose another one in the meantime.
    model: String,
    draft: Draft,
    /// Whether the reply knows that it has to [make way](Action::MakeWay). `None` if it never does.
    makes_way: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Purpose {
    Reply,
    /// If there's a place, it's only about what comes before that.
    Summary(Option<usize>),
}

#[derive(Debug)]
enum Progress {
    Checking,
    Checked(CallCheck),
    Running {
        cancelled: Option<Cancelled>,
        /// Nobody can wait for it any longer.
        is_detached: bool,
    },
}

#[derive(Clone, Copy, Debug)]
enum Cancelled {
    ByUser,
    ForRestart,
}

/// Everything that was saved about a session, as far as an agent needs it.
#[derive(Clone, Debug, Default)]
pub struct Saved {
    /// Every prompt that was ever accepted.
    pub prompts: Vec<KnownPrompt>,
    /// All records from the last [`Record::StretchStarted`] on, or from the beginning if there is
    /// none.
    pub entries: Vec<Entry>,
    /// What still goes on [in the background](InBackground), because the last host has handed it over.
    /// Everything else has ended with that host.
    pub alive: Vec<ExecutionId>,
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("the session has no beginning")]
pub struct NoBeginning;

/// What somebody has set going with one right, as far as it isn't over.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnderWay {
    /// Prompts that are still waiting.
    pub prompts: Vec<PromptId>,
    /// The running turn, unless it's about to end anyway.
    pub turn: Option<PromptId>,
    /// Calls that they have approved, whether they run by now or not.
    pub calls: Vec<ExecutionId>,
    /// What goes on in the background.
    pub background: Vec<ExecutionId>,
    /// Notes about what has ended there. These stay, but they don't start a turn any more.
    pub notes: Vec<PromptId>,
}

/// Collects what follows from an input.
struct Effects {
    now: Timestamp,
    /// See [`Agent::handle_for`].
    by: Option<GrantId>,
    records: Vec<Entry>,
    events: Vec<Event>,
    actions: Vec<Action>,
    /// A new prompt. Clients haven't seen it waiting yet.
    arrived: Option<PromptId>,
}

impl Effects {
    fn new(now: Timestamp) -> Self {
        Self {
            now,
            by: None,
            records: Vec::new(),
            events: Vec::new(),
            actions: Vec::new(),
            arrived: None,
        }
    }

    fn into_step(self, answer: Result<Taken, Refusal>) -> Step {
        Step {
            records: self.records,
            output: Output {
                answer,
                events: self.events,
                actions: self.actions,
            },
        }
    }
}

enum Next {
    /// Something has changed, so look again.
    Again,
    /// Nothing more to do until something is reported, or until this time.
    Wait(Option<Timestamp>),
}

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
        let state = State::new(model.clone(), []);
        let mut agent = Self::with(session, state, setup, seed);
        let mut fx = Effects::new(now);
        agent.save(&mut fx, Record::ModelChosen(model));
        (agent, fx.into_step(Ok(Taken::Done)))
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
        let model = match saved.entries.first().map(|entry| &entry.record) {
            Some(Record::ModelChosen(model)) => model.clone(),
            Some(Record::StretchStarted(stretch)) => stretch.carried.model.clone(),
            _ => return Err(NoBeginning),
        };
        let mut state = State::new(model, saved.prompts);
        for entry in &saved.entries {
            state.apply(entry.at, &entry.record);
        }
        let mut agent = Self::with(session, state, setup, seed);
        let mut fx = Effects::new(now);
        agent.settle_lost_calls(&mut fx);
        agent.settle_lost_background(&mut fx, &saved.alive);
        Ok((agent, fx.into_step(Ok(Taken::Done))))
    }

    fn with(session: SessionId, state: State, setup: Setup, seed: u64) -> Self {
        Self {
            session,
            setup,
            ids: Ids::new(seed),
            state,
            live: Live {
                held: true,
                ..Live::default()
            },
        }
    }

    pub fn handle(&mut self, now: Timestamp, input: Input) -> Step {
        self.handle_for(None, now, input)
    }

    /// The same for somebody who may lose the right to do this one day. Prompts, approvals and turns
    /// that they set going remember it, and end with it, see [`Input::TakeBack`].
    pub fn handle_for(&mut self, by: Option<GrantId>, now: Timestamp, input: Input) -> Step {
        let mut fx = Effects::new(now);
        fx.by = by;
        let answer = self.take(&mut fx, input);
        self.advance(&mut fx);
        // A prompt that started at once was never seen waiting.
        if let Some(prompt) = fx.arrived.and_then(|id| self.find_waiting(id))
            && !prompt.delivery.is_note()
        {
            fx.events.insert(0, Event::PromptWaiting(prompt.clone()));
        }
        fx.into_step(answer)
    }

    /// Whether there are others who may have something to say, see [`Action::Consult`]. It's off
    /// after a start.
    pub fn consults(&mut self, consults: bool) {
        self.live.consults = consults;
    }

    /// Whether to keep the conversation in the server's cache while nobody asks anything, see
    /// [`Action::Refresh`]. It's off after a start.
    pub fn keeps_cache(&mut self, keeps: bool) {
        self.live.keeps_cache = keeps;
    }

    /// Says how large the images of the conversation are, and whatever else is sent like them. Without
    /// this, the agent takes all of it for missing. Then it only finds out from a server that a request
    /// has too many bytes.
    pub fn knows_sizes(&mut self, size_of: Arc<SizeOf>) {
        self.live.sizes = Sizes(size_of);
    }

    /// Counts from the next request on, see [`Setup`].
    pub fn set_setup(&mut self, setup: Setup) {
        if self.live.first_trust.is_empty() {
            self.live.first_trust.clone_from(&setup.trust);
        }
        self.setup = setup;
    }

    /// What the user trusted when the current stretch started. If an earlier version has started it,
    /// nobody knows that. Then it counts as unchanged, because otherwise every conversation would
    /// lose the server's cache with an update.
    fn trust_before(&self) -> &Trust {
        let head = self.state.stretch.as_ref().map(|head| &head.trust);
        let known = head.filter(|trust| !trust.is_empty());
        known.unwrap_or(&self.live.first_trust)
    }

    // What others may want to know.

    pub fn status(&self) -> Status {
        let is_open = |call: &PlannedCall| matches!(call.phase, Phase::Asked { .. });
        match (&self.state.carried.turn, &self.state.carried.failed) {
            (Some(_), _) if self.state.calls.iter().any(is_open) => Status::NeedsApproval,
            (Some(_), _) => Status::Working,
            (None, Some(_)) => Status::Failed,
            (None, None) => Status::Idle,
        }
    }

    /// Whether a turn is running or would start by itself, or something goes on in the background. Then
    /// the session has to be opened again after a restart.
    pub fn is_unfinished(&self) -> bool {
        let carried = &self.state.carried;
        carried.turn.is_some()
            || !carried.background.is_empty()
            || self.state.next_prompt().is_some()
    }

    /// Whether everything that somebody wanted is done: no turn runs or would start by itself, and the
    /// agent waits for nothing in the background. A server that stays doesn't count.
    pub fn is_done(&self) -> bool {
        self.state.carried.turn.is_none()
            && self.waits_for().next().is_none()
            && self.state.next_prompt().is_none()
    }

    /// What goes on in the background. The one that was started first comes first.
    pub fn background(&self) -> &[InBackground] {
        &self.state.carried.background
    }

    /// The turn in which this call has started, if it goes on in the background and that one isn't running.
    pub fn earlier_turn_of(&self, call: Option<ExecutionId>) -> Option<PromptId> {
        let mut background = self.background().iter();
        let turn = background.find(|it| Some(it.call) == call)?.turn;
        turn.filter(|turn| self.turn() != Some(*turn))
    }

    /// The turn for which this was [sent once more](Action::Refresh), if that one isn't running any more, and its
    /// [work](Prompt::work).
    pub fn earlier_turn_kept_by(&self, request: RequestId) -> Option<(PromptId, Option<PromptId>)> {
        let refreshing = self.live.refreshing.as_ref();
        let refreshing = refreshing.filter(|it| it.id == request)?;
        refreshing
            .turn
            .filter(|(turn, _)| self.turn() != Some(*turn))
    }

    /// The turn after which the model will be asked again: the one that runs, or one that has left a task for
    /// which the agent waits. The second one is its [work](Prompt::work).
    fn at_work(&self) -> Option<(PromptId, Option<PromptId>)> {
        let goes_on = |work: Option<PromptId>| {
            let halted = &self.live.halted;
            work.is_none_or(|work| !halted.contains_key(&work))
        };
        if let Some(turn) = &self.state.carried.turn {
            let is_it = turn.stop.is_none() && goes_on(turn.work);
            return is_it.then_some((turn.id, turn.work));
        }
        let awaited: BTreeSet<ExecutionId> = self.waits_for().map(|it| it.call).collect();
        // If it has ended just now, the next turn is about to start.
        let mut left = self.background().iter();
        left.find_map(|it| {
            let is_it = awaited.contains(&it.call) && goes_on(it.work);
            Some((it.turn.filter(|_| is_it)?, it.work))
        })
    }

    /// The tasks in the background for which the agent waits, and then it goes on by itself. One that has
    /// just ended or is [silent](InBackground::is_silent) is still in here, until the agent has heard of
    /// that. None of them is from a work that was [broken off](Self::is_broken_off).
    pub fn waits_for(&self) -> impl Iterator<Item = &InBackground> {
        let carried = &self.state.carried;
        let goes_on = |work| self.state.goes_on_with(work);
        let turn = carried.turn.as_ref().map(|turn| turn.work);
        let notes = carried.waiting.iter();
        let notes = notes.filter(|note| note.delivery == Delivery::Wake);
        // A running turn of the same work takes the note along, so nobody waits for that.
        let is_news = |call| {
            let mut notes = notes.clone();
            notes.any(|note| note.silent == Some(call) && turn != Some(note.work))
        };
        let tasks = carried.background.iter();
        let tasks = tasks.filter(|it| it.kind == Background::Task && goes_on(it.work));
        let tasks: Vec<_> = tasks
            .filter(|it| !it.is_silent || is_news(it.call))
            .collect();
        let ended = notes.filter(move |note| goes_on(note.work));
        let ended = ended.filter_map(|note| Some(&note.ended.as_ref()?.what));
        ended.chain(tasks)
    }

    /// What this [work](Prompt::work) has left in the background that starts another turn of it. That's
    /// nothing if it was [broken off](Self::is_broken_off). `None` stands for the user's own, as always.
    pub fn left_by(&self, work: Option<PromptId>) -> Left {
        let carried = &self.state.carried;
        if carried.is_broken_off(work) {
            return Left::Nothing;
        }
        let mut waiting = carried.waiting.iter();
        let is_news = |it: &Prompt| it.delivery == Delivery::Wake && it.work == work;
        if waiting.any(is_news) {
            return Left::Awaited;
        }
        let tasks = carried.background.iter();
        let tasks = tasks.filter(|it| it.kind == Background::Task && it.work == work);
        match tasks.map(|it| it.is_silent).min() {
            None => Left::Nothing,
            Some(true) => Left::Silent,
            Some(false) => Left::Awaited,
        }
    }

    /// Which [work](Prompt::work) the running turn does. `None` if no turn runs.
    pub fn work_of_turn(&self) -> Option<Option<PromptId>> {
        self.state.carried.turn.as_ref().map(|turn| turn.work)
    }

    /// The last turn, if it has failed and can be resumed, and whose [work](Prompt::work) it was.
    pub fn failed(&self) -> Option<(PromptId, Option<PromptId>)> {
        let failed = self.state.carried.failed.as_ref();
        failed.map(|failed| (failed.id, failed.work))
    }

    /// Whether that was because of an [outage](FailureKind::is_outage).
    pub fn has_outage(&self) -> bool {
        let failed = self.state.carried.failed.as_ref();
        failed.is_some_and(|failed| failed.failure.kind.is_outage())
    }

    /// Whether nothing of this [work](Prompt::work) starts by itself: its last turn here was stopped, has
    /// failed or was refused, and nobody has gone on with it since then. If somebody else has taken it over,
    /// that's not so any more, and nothing of it is left.
    pub fn is_broken_off(&self, work: Option<PromptId>) -> bool {
        self.state.carried.is_broken_off(work)
    }

    /// Each [work](Prompt::work) of which something is here: a waiting prompt, the running turn, the last
    /// one if it was broken off, or something in the background.
    pub fn works(&self) -> Vec<PromptId> {
        let carried = &self.state.carried;
        let waiting = carried.waiting.iter().filter_map(|prompt| prompt.work);
        let turn = carried.turn.iter().filter_map(|turn| turn.work);
        let background = carried.background.iter().filter_map(|it| it.work);
        let mut works: Vec<PromptId> = waiting
            .chain(turn)
            .chain(carried.to_take_over)
            .chain(background)
            .collect();
        works.sort();
        works.dedup();
        works
    }

    /// Whether nothing is running: no request, no call. On hold, this means that the session can
    /// be closed and handed over. What goes on in the background doesn't count, unless it was just
    /// told to end.
    pub fn is_at_rest(&self) -> bool {
        let is_busy =
            |work: &Progress| matches!(work, Progress::Checking | Progress::Running { .. });
        let is_waiting = self.live.asking.is_some() || self.live.consulting.is_some();
        !is_waiting && !self.live.work.values().any(is_busy) && self.live.stopping.is_empty()
    }

    pub fn is_on_hold(&self) -> bool {
        self.live.held
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    pub fn model(&self) -> &ModelChoice {
        &self.state.carried.model
    }

    /// The running turn.
    pub fn turn(&self) -> Option<PromptId> {
        self.state.carried.turn.as_ref().map(|turn| turn.id)
    }

    /// What this tool has [returned](ToolOutcome::state) last time.
    pub fn tool_state(&self, tool: &str) -> Option<&Value> {
        self.state.carried.tool_states.get(tool)
    }

    /// As the model knows them. It hears of a change with its next stretch.
    pub fn known_tools(&self) -> &[ToolSpec] {
        let head = self.state.stretch.as_ref();
        head.map_or(&[], |head| &head.tools)
    }

    /// Those that nobody has to look at again in this stretch, see [`CallEnded::instructions`].
    pub fn known_instructions(&self) -> BTreeSet<String> {
        let head = self.state.stretch.as_ref();
        head.map_or_else(BTreeSet::new, |head| head.instructions.clone())
    }

    /// The waiting prompts in their order. Steering ones go first all the same.
    pub fn waiting(&self) -> &[Prompt] {
        &self.state.carried.waiting
    }

    /// Whether this was accepted at some time, and its content is still the same.
    pub fn knows(&self, id: PromptId, message: &UserMessage) -> bool {
        let known = self.state.known.get(&id);
        known.is_some_and(|known| known.hash == KnownPrompt::hash_of(message))
    }

    /// All rights with which somebody has set something going here that isn't over.
    pub fn grants(&self) -> Vec<GrantId> {
        let carried = &self.state.carried;
        let waiting = carried.waiting.iter().filter_map(|prompt| prompt.by);
        let turn = carried.turn.iter().filter(|turn| turn.stop.is_none());
        let turn = turn.flat_map(|turn| turn.by.iter().copied());
        let calls = self.calls_by_others().map(|(_, by)| by);
        let background = self
            .background_to_keep()
            .flat_map(|it| it.by.iter().copied());
        let mut grants: Vec<GrantId> = waiting.chain(turn).chain(calls).chain(background).collect();
        grants.sort();
        grants.dedup();
        grants
    }

    /// What was set going with this right and isn't over.
    pub fn under_way(&self, grant: GrantId) -> UnderWay {
        let carried = &self.state.carried;
        let waiting = carried.waiting.iter();
        let waiting = waiting.filter(|prompt| prompt.by == Some(grant));
        let (notes, prompts): (Vec<&Prompt>, Vec<&Prompt>) =
            waiting.partition(|prompt| prompt.ended.is_some() || prompt.silent.is_some());
        let turn = carried.turn.as_ref().filter(|turn| turn.stop.is_none());
        let calls = self.calls_by_others().filter(|(_, by)| *by == grant);
        let background = self.background_to_keep();
        UnderWay {
            prompts: prompts.iter().map(|prompt| prompt.id).collect(),
            turn: turn.filter(|it| it.by.contains(&grant)).map(|it| it.id),
            calls: calls.map(|(id, _)| id).collect(),
            background: background
                .filter(|it| it.by.contains(&grant))
                .map(|it| it.call)
                .collect(),
            notes: notes.iter().map(|note| note.id).collect(),
        }
    }

    /// What goes on in the background, as long as nobody wants it to end, and nobody else looks after
    /// it.
    fn background_to_keep(&self) -> impl Iterator<Item = &InBackground> {
        let Live {
            stopping, moved, ..
        } = &self.live;
        let all = self.state.carried.background.iter();
        all.filter(|it| !stopping.contains_key(&it.call) && !moved.contains(&it.call))
    }

    /// The calls that were approved with some right and haven't ended or been cancelled since.
    fn calls_by_others(&self) -> impl Iterator<Item = (ExecutionId, GrantId)> {
        let is_cancelled = |id| {
            let work = self.live.work.get(id);
            let is_cancelled = |work: &Progress| {
                matches!(
                    work,
                    Progress::Running {
                        cancelled: Some(_),
                        ..
                    }
                )
            };
            work.is_some_and(is_cancelled)
        };
        self.state
            .calls
            .iter()
            .filter_map(move |call| match call.phase {
                Phase::Approved { by, .. } => Some((call.id, by?)),
                Phase::Started { by, .. } if !is_cancelled(&call.id) => Some((call.id, by?)),
                _ => None,
            })
    }

    /// Whether this call runs because the user has agreed to it.
    pub fn is_approved(&self, call: ExecutionId) -> bool {
        let mut calls = self.state.calls.iter().filter(|it| it.id == call);
        calls.any(|it| matches!(it.phase, Phase::Started { approved: true, .. }))
    }

    /// The calls that need the user's approval.
    pub fn questions(&self) -> Vec<Call> {
        let calls = self.state.calls.iter();
        calls
            .filter(|call| matches!(call.phase, Phase::Asked { .. }))
            .map(show)
            .collect()
    }

    /// What the model has written of its current reply. It isn't saved yet, so it's missing in a
    /// turn that comes from the disk.
    pub fn unsaved_items(&self) -> Vec<Item> {
        match &self.live.asking {
            Some(asking) if asking.purpose == Purpose::Reply => asking.draft.items(),
            _ => Vec::new(),
        }
    }

    pub fn context(&self) -> ContextUse {
        context::context_use(&self.state, &self.setup)
    }

    /// Whether the chosen model has replied with the chosen effort, and its server should still have
    /// the conversation in its cache. If not, the next request costs the full price anyway, except
    /// with models that don't mind another effort.
    pub fn is_cached(&self, now: Timestamp) -> bool {
        context::is_cached(&self.state, now)
    }

    /// Everything that follows from the records, so that tests can compare two agents.
    #[doc(hidden)]
    pub fn saved_state(&self) -> Value {
        self.state.to_json()
    }

    // What has happened.

    fn take(&mut self, fx: &mut Effects, input: Input) -> Result<Taken, Refusal> {
        match input {
            Input::Prompt(prompt) => self.take_prompt(fx, prompt),
            Input::StartPrompt(id) => self.start_prompt(fx, id),
            Input::RemovePrompt(id) => self.remove_prompt(fx, id),
            Input::OrderPrompts(order) => Ok(self.order_prompts(fx, &order)),
            Input::Decide { call, decision } => self.decide(fx, call, decision),
            Input::Stop { turn } => match &self.state.carried.turn {
                Some(running) if running.id == turn && !running.is_stopped() => {
                    let goes_on = false;
                    self.save(fx, Record::StopWanted { turn, goes_on });
                    Ok(Taken::Done)
                }
                Some(running) if running.id == turn => Ok(Taken::Already),
                _ => Err(Refusal::NotRunning),
            },
            Input::Halt { work, message } => {
                if !self.works().contains(&work) {
                    return Err(Refusal::NotRunning);
                }
                self.live.halted.insert(work, message);
                Ok(Taken::Done)
            }
            Input::Lift { work } => match self.live.halted.remove(&work) {
                Some(_) => Ok(Taken::Done),
                None => Ok(Taken::Already),
            },
            Input::Resume { turn } => match &self.state.carried.failed {
                Some(failed) if failed.id == turn => {
                    if let Some(work) = failed.work {
                        self.live.halted.remove(&work);
                    }
                    self.save(fx, Record::TurnResumed { turn, by: fx.by });
                    fx.events.push(Event::TurnResumed { turn });
                    Ok(Taken::Done)
                }
                _ => Err(Refusal::NotResumable),
            },
            Input::AllowAll(allows) => Ok(self.allow_all(fx, allows)),
            Input::UseModel(model) => Ok(self.use_model(fx, model)),
            Input::Moved { from, to } => self.move_to(fx, &from, &to),
            Input::TakeBack(grants) => Ok(self.take_back(fx, &grants)),

            Input::Reply { request, event } => Ok(self.take_reply(fx, request, event)),
            Input::Picture {
                request,
                address,
                picture,
            } => Ok(self.show_picture(fx, request, address, picture)),
            Input::ReplyFailed { request, error } => Ok(self.take_failure(fx, request, error)),
            Input::Refreshed { request, result } => Ok(self.take_refresh(fx, request, result)),
            Input::Spent { call, model, usage } => {
                let record = Record::Spent {
                    turn: self.earlier_turn_of(call),
                    call,
                    model,
                    usage,
                };
                let is_earlier = matches!(record, Record::Spent { turn: Some(_), .. });
                self.save(fx, record);
                if let Some(turn) = self.turn().filter(|_| !is_earlier) {
                    self.show_usage(fx, turn);
                }
                Ok(Taken::Done)
            }
            Input::Advised { request, notes } => Ok(self.take_advice(fx, request, notes)),
            Input::Checked { call, check } => Ok(self.take_check(fx, call, check)),
            Input::Ran { call, outcome } => Ok(self.take_outcome(fx, call, outcome)),
            Input::BackgroundEnded { call, outcome } => {
                Ok(self.take_background_end(fx, call, outcome))
            }
            Input::BackgroundSilent { call, parts } => Ok(self.take_silence(fx, call, parts)),
            Input::StopBackground { call, why } => Ok(self.end_background(fx, call, why)),
            Input::BackgroundMoved { call } => {
                self.live.stopping.remove(&call);
                self.live.moved.insert(call);
                Ok(Taken::Done)
            }

            Input::Hold => {
                self.live.held = true;
                Ok(Taken::Done)
            }
            Input::Release => {
                self.live.held = false;
                Ok(Taken::Done)
            }
            Input::Interrupt => {
                self.interrupt(fx);
                Ok(Taken::Done)
            }
            Input::Detach => {
                for planned in self.open_calls() {
                    self.detach_call(fx, planned.id);
                }
                Ok(Taken::Done)
            }
            Input::Wake => {
                self.live.wake = None;
                Ok(Taken::Done)
            }
            Input::Changed(changed) => {
                self.save(fx, Record::Changed(changed));
                Ok(Taken::Done)
            }
        }
    }

    fn allow_all(&mut self, fx: &mut Effects, allows: bool) -> Taken {
        let allows = allows.then_some(fx.by);
        if self.live.allows_all == allows {
            return Taken::Already;
        }
        self.live.allows_all = allows;
        if let Some(by) = allows {
            let calls = self.state.calls.iter();
            let open = calls.filter(|call| matches!(call.phase, Phase::Asked { .. }));
            for id in open.map(|call| call.id).collect::<Vec<_>>() {
                self.save(fx, Record::Approved { call: id, by });
                self.show_call(fx, id);
            }
        }
        Taken::Done
    }

    /// Says whether anybody is asked about calls, unless that's what the model has heard last. If a
    /// summary has replaced it, it hears it once more.
    fn tell_who_is_asked(&mut self, fx: &mut Effects, turn: PromptId) {
        let is = |message: &Message, text| matches!(message, Message::User(it) if *it == words::note(text));
        let mut history = self.state.history.iter().rev();
        let heard = history.find_map(|message| match () {
            () if is(message, words::NOBODY_IS_ASKED) => Some(true),
            () if is(message, words::USER_IS_ASKED) => Some(false),
            () => None,
        });
        let (text, why) = match self.live.allows_all {
            Some(_) if heard != Some(true) => (words::NOBODY_IS_ASKED, NoteReason::AllowsAll),
            None if heard == Some(true) => (words::USER_IS_ASKED, NoteReason::AsksAgain),
            _ => return,
        };
        self.note(fx, turn, text, why);
    }

    fn use_model(&mut self, fx: &mut Effects, model: ModelChoice) -> Taken {
        if model == self.state.carried.model {
            return Taken::Already;
        }
        self.save(fx, Record::ModelChosen(model.clone()));
        fx.events.push(Event::ModelChosen(model));
        Taken::Done
    }

    fn move_to(&mut self, fx: &mut Effects, from: &Path, to: &Path) -> Result<Taken, Refusal> {
        if self.state.carried.turn.is_some() {
            return Err(Refusal::Busy);
        }
        // Without one, the model hasn't heard of the old folder.
        if self.state.stretch.is_some() {
            let stretch = context::renewed(&self.state, &self.setup, &*self.live.sizes.0);
            self.save(fx, Record::StretchStarted(Box::new(stretch)));
            let parts = vec![Part::Text(words::moved(from, to))];
            let note = self.own_note(fx, Delivery::Note, parts);
            self.save(fx, Record::PromptAccepted(note));
        }
        Ok(Taken::Done)
    }

    fn find_waiting(&self, id: PromptId) -> Option<&Prompt> {
        let mut waiting = self.state.carried.waiting.iter();
        waiting.find(|prompt| prompt.id == id)
    }

    fn take_prompt(&mut self, fx: &mut Effects, prompt: Prompt) -> Result<Taken, Refusal> {
        let waiting = self.find_waiting(prompt.id);
        // Whoever only wants something else sooner doesn't answer for that.
        let is_same = |waiting: &&Prompt| {
            waiting.work.is_some()
                && waiting.work == prompt.work
                && waiting.message == prompt.message
        };
        let by = match waiting.filter(is_same) {
            Some(waiting) => waiting.by,
            None => fx.by,
        };
        let prompt = Prompt { by, ..prompt };
        let says_something = |part: &Part| match part {
            Part::Text(text) => !text.trim().is_empty(),
            Part::Image { .. } | Part::File { .. } => true,
        };
        if !prompt.message.parts.iter().any(says_something) {
            return Err(Refusal::Empty);
        }
        if let Some(waiting) = self.find_waiting(prompt.id) {
            // Whose work it is may be different by now. If it only comes twice, that says nothing new.
            let known = Prompt {
                work: prompt.work,
                ..waiting.clone()
            };
            if known == prompt {
                return Ok(Taken::Already);
            }
            let (id, before) = (prompt.id, waiting.delivery);
            self.save(fx, Record::PromptAccepted(prompt.clone()));
            if !prompt.delivery.is_note() {
                fx.events.push(Event::PromptWaiting(prompt));
                if before.is_note() {
                    // It's new to clients, so they put it at the end.
                    self.show_order(fx);
                }
            } else if !before.is_note() {
                // Clients don't show notes.
                let delivery = before;
                fx.events.push(Event::PromptRemoved { id, delivery });
            }
            return Ok(Taken::Done);
        }
        match self.state.known.get(&prompt.id) {
            Some(known) if known.removed => Err(Refusal::Removed),
            Some(known) if known.hash == KnownPrompt::hash_of(&prompt.message) => {
                Ok(Taken::Already)
            }
            Some(_) => Err(Refusal::AlreadyStarted),
            None => {
                fx.arrived = Some(prompt.id);
                self.save(fx, Record::PromptAccepted(prompt));
                Ok(Taken::Done)
            }
        }
    }

    fn start_prompt(&mut self, fx: &mut Effects, id: PromptId) -> Result<Taken, Refusal> {
        let Some(prompt) = self.find_waiting(id).cloned() else {
            return match self.state.known.get(&id) {
                Some(known) if known.removed => Err(Refusal::Removed),
                Some(_) => Ok(Taken::Already),
                None => Err(Refusal::UnknownPrompt),
            };
        };
        let carried = &self.state.carried;
        let is_broken_off = carried.is_broken_off(prompt.work);
        match &carried.turn {
            Some(turn) if turn.stop.is_none() && !is_broken_off => Err(Refusal::Busy),
            // On hold. It will start by itself, so it only has to be the first one.
            None if !is_broken_off => Ok(self.order_prompts(fx, &[id])),
            turn => {
                // Whoever starts it now also answers for it, unless it's somebody else's work.
                let is_theirs = prompt.work.is_none_or(|work| carried.was_stopped(work));
                let starter = fx.by.filter(|_| turn.is_none() && is_theirs);
                let waits = turn.is_some() || self.live.held;
                // At the end and saved once more, this counts like a new one that arrives after the stop. If
                // somebody else is at work here in the meantime, it comes after that.
                let others = carried.waiting.iter().map(|prompt| prompt.id);
                let order: Vec<_> = others.filter(|other| *other != id).chain([id]).collect();
                self.order_prompts(fx, &order);
                let accepted = Prompt {
                    by: starter.or(prompt.by),
                    from_agent: false,
                    delivery: Delivery::Queue,
                    ..prompt
                };
                self.save(fx, Record::PromptAccepted(accepted.clone()));
                if waits {
                    fx.events.push(Event::PromptWaiting(accepted));
                }
                Ok(Taken::Done)
            }
        }
    }

    fn remove_prompt(&mut self, fx: &mut Effects, id: PromptId) -> Result<Taken, Refusal> {
        if let Some(prompt) = self.find_waiting(id) {
            let delivery = prompt.delivery;
            self.save(fx, Record::PromptRemoved { id });
            if !delivery.is_note() {
                fx.events.push(Event::PromptRemoved { id, delivery });
            }
            return Ok(Taken::Done);
        }
        match self.state.known.get(&id) {
            Some(known) if known.removed => Ok(Taken::Already),
            Some(_) => Err(Refusal::AlreadyStarted),
            None => Err(Refusal::UnknownPrompt),
        }
    }

    fn take_back(&mut self, fx: &mut Effects, grants: &[GrantId]) -> Taken {
        let is_lost = |by: &mut Option<GrantId>| by.is_some_and(|by| grants.contains(&by));
        self.live.allows_all.take_if(is_lost);
        let was_answered = self.state.is_answered();
        let mut stops = false;
        let grants = grants.iter().map(|grant| self.under_way(*grant));
        let lost: Vec<UnderWay> = grants.filter(|it| *it != UnderWay::default()).collect();
        if lost.is_empty() {
            return Taken::Already;
        }
        for UnderWay {
            prompts,
            turn,
            calls,
            background,
            notes,
        } in lost
        {
            for id in prompts {
                let _ = self.remove_prompt(fx, id);
            }
            for call in background {
                self.end_background(fx, call, Stopped::NoRight);
            }
            for id in notes {
                if let Some(note) = self.find_waiting(id).cloned() {
                    let (delivery, by) = (Delivery::Note, None);
                    let note = Prompt {
                        delivery,
                        by,
                        ..note
                    };
                    self.save(fx, Record::PromptAccepted(note));
                }
            }
            for id in calls {
                let phase = self.find_call(id).map(|call| &call.phase);
                if let Some(Phase::Approved { .. }) = phase {
                    let text = words::APPROVAL_IS_GONE.to_owned();
                    self.end_unrun_call(fx, id, CallEnd::NotRun, text);
                } else {
                    self.cancel_call(fx, id, Cancelled::ByUser);
                }
            }
            stops |= turn.is_some();
        }
        // After a stop, nothing starts by itself, because the user may want to change what waits. But
        // this wasn't their stop, and they may not even be here. The same goes for a stop that somebody
        // only wanted for a prompt that's gone now.
        let carried = &self.state.carried;
        if let Some(turn) = &carried.turn
            && (stops || was_answered && turn.is_stopped() && !self.state.is_answered())
        {
            let (turn, goes_on) = (turn.id, true);
            self.save(fx, Record::StopWanted { turn, goes_on });
        }
        Taken::Done
    }

    fn order_prompts(&mut self, fx: &mut Effects, wanted: &[PromptId]) -> Taken {
        let waiting = &self.state.carried.waiting;
        let before: Vec<PromptId> = waiting.iter().map(|prompt| prompt.id).collect();
        let mut order: Vec<PromptId> = Vec::new();
        for id in wanted.iter().chain(&before) {
            if before.contains(id) && !order.contains(id) {
                order.push(*id);
            }
        }
        if order == before {
            return Taken::Already;
        }
        self.save(fx, Record::PromptsOrdered { order });
        self.show_order(fx);
        Taken::Done
    }

    fn show_order(&self, fx: &mut Effects) {
        let waiting = self.state.carried.waiting.iter();
        let shown = waiting.filter(|prompt| !prompt.delivery.is_note());
        let order = shown.map(|prompt| prompt.id).collect();
        fx.events.push(Event::PromptsOrdered(order));
    }

    fn decide(
        &mut self,
        fx: &mut Effects,
        id: ExecutionId,
        decision: Decision,
    ) -> Result<Taken, Refusal> {
        let is_open = self
            .find_call(id)
            .is_some_and(|call| matches!(call.phase, Phase::Asked { .. }));
        if !is_open {
            return Err(Refusal::NotOpen);
        }
        match decision {
            Decision::Approve => {
                let by = fx.by;
                self.save(fx, Record::Approved { call: id, by });
                self.show_call(fx, id);
            }
            Decision::Deny { message } => {
                let text = words::denied(message.as_deref());
                let ended = CallEnded::unrun(id, CallEnd::Denied, text);
                // Without a message, the agent has nothing to do for them.
                let by = fx.by.filter(|_| message.is_some());
                self.end_call(fx, CallEnded { by, ..ended });
            }
        }
        Ok(Taken::Done)
    }

    fn take_reply(&mut self, fx: &mut Effects, request: RequestId, event: ReplyEvent) -> Taken {
        let (Some(turn), Some(asking)) = (self.turn(), &mut self.live.asking) else {
            return Taken::TooLate;
        };
        if asking.draft.request != request {
            return Taken::TooLate;
        }
        match event {
            ReplyEvent::Finished(reply) => {
                let Some(asking) = self.live.asking.take() else {
                    return Taken::TooLate;
                };
                if asking.purpose == Purpose::Reply {
                    let suspected = self.live.suspected.take();
                    let is_it = |model: &String| *model == reply.model;
                    self.live.whole.extend(suspected.filter(is_it));
                }
                let is_refusal = reply.stop == StopReason::Refusal;
                match asking.purpose {
                    Purpose::Reply if is_refusal && self.state.may_mind_way() => {
                        fx.events.extend(asking.draft.drop_all(turn));
                        let message = words::REFUSED_THOUGHT.to_owned();
                        self.try_without_thought(fx, turn, message, reply.usage);
                    }
                    Purpose::Reply if is_refusal && self.state.refused().is_some() => {
                        self.try_without_refused(fx, turn, asking.draft, reply.usage);
                    }
                    Purpose::Reply => self.take_whole_reply(fx, turn, asking.draft, *reply),
                    Purpose::Summary(until) => {
                        // The user may have chosen another one in the meantime.
                        let until =
                            until.map(|until| (until, Whole::of(&self.state, &asking.model)));
                        self.take_summary(fx, turn, &reply, until);
                    }
                }
            }
            piece if asking.purpose == Purpose::Reply => {
                let ids = &mut self.ids;
                let new_id = || ids.execution(fx.now);
                let events = asking.draft.add(turn, fx.now, piece, new_id);
                fx.events.extend(events);
            }
            _ => {}
        }
        Taken::Done
    }

    fn show_picture(
        &mut self,
        fx: &mut Effects,
        request: RequestId,
        address: String,
        picture: Picture,
    ) -> Taken {
        let (Some(turn), Some(asking)) = (self.turn(), &mut self.live.asking) else {
            return Taken::TooLate;
        };
        if asking.draft.request != request {
            return Taken::TooLate;
        }
        if asking.purpose == Purpose::Reply {
            fx.events.extend(asking.draft.show(turn, address, picture));
        }
        Taken::Done
    }

    fn take_whole_reply(
        &mut self,
        fx: &mut Effects,
        turn: PromptId,
        draft: Draft,
        reply: AssistantMessage,
    ) {
        let request = draft.request;
        let ids = &mut self.ids;
        let Settled {
            calls,
            thinking,
            pictures,
            events,
        } = draft.settle(turn, fx.now, &reply, || ids.execution(fx.now));
        fx.events.extend(events);

        let problems = self.problems(&reply);
        let too_early = ends_early(&reply);
        let stop = reply.stop.clone();
        let has_usage = reply.usage.is_some();
        self.save(
            fx,
            Record::Replied {
                request,
                reply,
                calls: calls.clone(),
                thinking,
                pictures,
            },
        );
        if has_usage {
            self.show_usage(fx, turn);
        }
        let end = match stop {
            StopReason::Refusal => CallEnd::Skipped,
            _ => CallEnd::NotRun,
        };
        for (id, problem) in calls.iter().zip(problems) {
            if let Some(problem) = problem {
                self.end_unrun_call(fx, *id, end, problem);
            }
        }

        let text = match too_early {
            _ if stop == StopReason::Refusal => return self.end_turn(fx, TurnEnd::Refused),
            _ if !calls.is_empty() => return,
            // What comes next is what it has made way for.
            _ if stop.is_made_way() => return,
            // Others may have to be asked first. Without them, nothing keeps it from ending now.
            _ if self.state.fresh.is_ending => {
                if !self.wants_to_consult() {
                    self.end_turn(fx, TurnEnd::Completed);
                }
                return;
            }
            Some(EndsEarly::OutputLimit) => words::REPLY_CUT_OFF,
            Some(EndsEarly::NoCall) => words::NO_CALL,
            Some(EndsEarly::Empty) | None => words::NO_REPLY,
        };
        self.note(fx, turn, text, NoteReason::CutOff);
    }

    /// Whether others have to be asked before the agent goes on.
    fn wants_to_consult(&self) -> bool {
        let fresh = &self.state.fresh;
        let is_enough = fresh.is_ending && self.state.carried.reminders >= MOST_REMINDERS;
        self.live.consults && !fresh.consulted && !is_enough
    }

    fn consult(&mut self, fx: &mut Effects) -> Next {
        let fresh = self.state.fresh.clone();
        let moment = Moment {
            memory: self.state.stretch.as_ref().map(|head| head.since),
            about: match fresh.is_ending {
                true => Matter::End {
                    notes: self.state.carried.reminders,
                },
                false => Matter::Request {
                    prompt: fresh.prompt,
                    calls: fresh.calls,
                },
            },
        };
        self.save(fx, Record::Consulted);
        let id = self.ids.request(fx.now);
        self.live.consulting = Some(id);
        fx.actions.push(Action::Consult { id, moment });
        Next::Wait(None)
    }

    fn take_advice(
        &mut self,
        fx: &mut Effects,
        request: RequestId,
        notes: Vec<(NoteReason, UserMessage)>,
    ) -> Taken {
        let is_ours = |consulting: &mut RequestId| *consulting == request;
        let consulting = self.live.consulting.take_if(is_ours);
        let (Some(turn), Some(_)) = (self.turn(), consulting) else {
            return Taken::TooLate;
        };
        for (why, note) in notes {
            self.tell(fx, turn, None, note, why);
        }
        Taken::Done
    }

    /// The model has refused something before, and it still gets that. Claude then refuses
    /// everything else, too. So this doesn't count, and it gets the same again without that.
    fn try_without_refused(
        &mut self,
        fx: &mut Effects,
        turn: PromptId,
        draft: Draft,
        usage: Option<Usage>,
    ) {
        fx.events.extend(draft.drop_all(turn));
        self.save(
            fx,
            Record::RequestFailed {
                failure: Failure {
                    kind: FailureKind::Rejected,
                    message: words::REFUSED_AGAIN.to_owned(),
                },
                retry_at: None,
                usage,
                bytes: None,
                without_files: false,
                of_another: false,
            },
        );
        if usage.is_some() {
            self.show_usage(fx, turn);
        }
    }

    /// A reply has made way, and the first request after that didn't work. The server may not take it
    /// back like that. Or it's Claude and was asked what it has found out so far: all of that is in a
    /// thought, and it doesn't talk about those. So the model gets the same again, but its last thought
    /// only as far as people can read it.
    fn try_without_thought(
        &mut self,
        fx: &mut Effects,
        turn: PromptId,
        message: String,
        usage: Option<Usage>,
    ) {
        let thoughts = self.last_thoughts();
        self.save(
            fx,
            Record::RequestFailed {
                failure: Failure {
                    kind: FailureKind::Rejected,
                    message,
                },
                retry_at: None,
                usage,
                bytes: None,
                without_files: false,
                of_another: false,
            },
        );
        if usage.is_some() {
            self.show_usage(fx, turn);
        }
        if let Some(thoughts) = thoughts {
            self.tell(fx, turn, None, thoughts, NoteReason::LastThought);
        }
    }

    /// No server has ever taken what's new here, and this one rejects the request. It may not like an image
    /// or a recording, although its tool or the user's app had no objection. Without this, no request would
    /// work any more, and the agent would never know why. So it hears the reason, and the model gets the same
    /// again without those.
    fn try_without_files(&mut self, fx: &mut Effects, turn: PromptId, failure: Failure) {
        let text = words::went_out(&failure.message);
        self.save(
            fx,
            Record::RequestFailed {
                failure,
                retry_at: None,
                usage: None,
                bytes: None,
                without_files: true,
                of_another: false,
            },
        );
        self.note(fx, turn, text, NoteReason::WentOut);
    }

    fn last_thoughts(&self) -> Option<UserMessage> {
        words::last_thoughts(made_way(&self.state.history).map(|(_, reply)| reply))
    }

    /// Why each call of this reply can't run.
    fn problems(&self, reply: &AssistantMessage) -> Vec<Option<String>> {
        let last = match reply.parts.last() {
            Some(AssistantPart::ToolCall(call)) => Some(call),
            _ => None,
        };
        let is_last = |call: &ToolCall| last.is_some_and(|last| std::ptr::eq(last, call));
        let tools = || {
            let tools = self.state.stretch.iter().flat_map(|head| head.tools.iter());
            tools.map(|tool| tool.name.as_str())
        };
        tool_calls(reply)
            .map(|call| {
                if reply.stop == StopReason::Refusal {
                    Some(words::DECLINED.to_owned())
                } else if reply.stop == StopReason::OutputLimit && is_last(call) {
                    Some(words::CALL_CUT_OFF.to_owned())
                } else if !tools().any(|tool| tool == call.name) {
                    Some(words::unknown_tool(&call.name, tools()))
                } else {
                    let problem = parse_arguments(&call.arguments).err();
                    problem.map(|problem| words::broken_arguments(&problem))
                }
            })
            .collect()
    }

    /// See [`Purpose::Summary`] for `until`. That's a place in the history that the model got.
    fn take_summary(
        &mut self,
        fx: &mut Effects,
        turn: PromptId,
        reply: &AssistantMessage,
        until: Option<(usize, Whole)>,
    ) {
        let texts = reply.parts.iter().filter_map(|part| match part {
            AssistantPart::Text(text) => Some(text.trim()),
            _ => None,
        });
        let text = texts.collect::<Vec<_>>().join("\n");
        let is_summary = !text.is_empty() && reply.stop != StopReason::Refusal;
        let text = is_summary.then_some(text);
        let before = self.live.telling.take();
        if let (Some(summary), Some((until, history))) = (&text, until) {
            // If that was about another one, this has started over.
            let before = before.filter(|before| before.history == history);
            self.live.telling = Some(Telling {
                history,
                until,
                summary: summary.clone(),
                requests: before.map_or(0, |before| before.requests) + 1,
            });
            if let Some(usage) = reply.usage {
                // The rest may never come, because the user stops it or the host dies.
                let record = Record::Spent {
                    call: None,
                    turn: None,
                    model: reply.model.clone(),
                    usage,
                };
                self.save(fx, record);
                self.show_usage(fx, turn);
            }
            return;
        }
        let usage = reply.usage.unwrap_or_default();
        let written = match (&text, &before) {
            (Some(text), _) => Written::All(text),
            (None, Some(before)) => Written::Some(&before.summary),
            (None, None) => Written::Nothing,
        };
        let (state, setup, size_of) = (&self.state, &self.setup, &*self.live.sizes.0);
        let stretch = context::summarised(state, setup, size_of, fx.now, written, Some(usage));
        self.start_stretch(fx, turn, stretch);
        self.show_usage(fx, turn);
    }

    fn take_failure(&mut self, fx: &mut Effects, request: RequestId, error: ModelError) -> Taken {
        let is_ours = |asking: &mut Asking| asking.draft.request == request;
        let (Some(turn), Some(asking)) = (self.turn(), self.live.asking.take_if(is_ours)) else {
            return Taken::TooLate;
        };
        fx.events.extend(asking.draft.drop_all(turn));
        // Then it wasn't about that.
        let is_rejected = error.kind == ModelErrorKind::Rejected;
        self.live.suspected.take_if(|_| is_rejected);

        let trouble = &self.state.carried.trouble;
        let is_too_long = error.kind == ModelErrorKind::InputTooLong;
        let is_too_large = error.kind == ModelErrorKind::TooManyBytes;
        let of_another = asking.model != self.state.carried.model.model;
        if of_another && error.kind != ModelErrorKind::SignInNeeded {
            self.save(
                fx,
                Record::RequestFailed {
                    failure: error.into(),
                    retry_at: None,
                    usage: None,
                    bytes: None,
                    without_files: false,
                    of_another,
                },
            );
        } else if error.kind.is_temporary() && trouble.failures < self.setup.limits.retries {
            let at = fx.now + self.pause(self.state.carried.trouble.failures, error.retry_after);
            let failure = Failure::from(error);
            self.save(
                fx,
                Record::RequestFailed {
                    failure: failure.clone(),
                    retry_at: Some(at),
                    usage: None,
                    bytes: None,
                    without_files: false,
                    of_another: false,
                },
            );
            fx.events.push(Event::Retrying { turn, failure, at });
        } else if is_rejected && asking.purpose == Purpose::Reply && self.state.may_mind_way() {
            let asked = self.state.whom.last();
            self.live.suspected = asked.map(|asked| asked.model.clone());
            self.try_without_thought(fx, turn, error.message, None);
        } else if is_rejected && asking.purpose == Purpose::Reply && self.state.may_mind_files() {
            self.try_without_files(fx, turn, error.into());
        } else if (is_too_long || is_too_large)
            && trouble.too_long.max(trouble.too_large) < MOST_SQUEEZES
        {
            let size_of = &*self.live.sizes.0;
            let bytes = is_too_large.then(|| bytes::of_request(&self.state, size_of));
            self.save(
                fx,
                Record::RequestFailed {
                    failure: error.into(),
                    retry_at: None,
                    usage: None,
                    bytes,
                    without_files: false,
                    of_another: false,
                },
            );
        } else {
            self.end_turn(fx, TurnEnd::Failed(error.into()));
        }
        Taken::Done
    }

    fn take_refresh(
        &mut self,
        fx: &mut Effects,
        request: RequestId,
        result: Result<Usage, ModelErrorKind>,
    ) -> Taken {
        let is_ours = |refreshing: &mut Refreshing| refreshing.id == request;
        let Some(Refreshing { turn, .. }) = self.live.refreshing.take_if(is_ours) else {
            return Taken::TooLate;
        };
        let turn = turn.map(|(turn, _)| turn);
        self.save(
            fx,
            Record::Refreshed {
                request,
                turn,
                usage: result.ok(),
                failure: result.err().map(FailureKind::from),
            },
        );
        if let Some(turn) = turn.filter(|turn| self.turn() == Some(*turn)) {
            self.show_usage(fx, turn);
        }
        Taken::Done
    }

    /// How long to wait after this many earlier failures.
    fn pause(&mut self, failures: u32, retry_after: Option<Duration>) -> Duration {
        let limits = &self.setup.limits;
        let factor = 1_u32.checked_shl(failures).unwrap_or(u32::MAX);
        let pause = limits.first_wait.saturating_mul(factor);
        let pause = pause.min(limits.longest_wait);
        // Whatever a server says, nobody waits longer than a month.
        let asked = retry_after.unwrap_or_default().min(LONGEST_PAUSE);
        let pause = pause.max(asked);
        // Up to a tenth more, so that sessions that failed together don't come back together.
        pause + pause.mul_f64(self.ids.fraction() / 10.0)
    }

    fn take_check(
        &mut self,
        fx: &mut Effects,
        call: ExecutionId,
        check: Result<CallCheck, String>,
    ) -> Taken {
        match self.live.work.get_mut(&call) {
            Some(progress @ Progress::Checking) => match check {
                Ok(check) => *progress = Progress::Checked(check),
                Err(problem) => self.end_unrun_call(fx, call, CallEnd::NotRun, problem),
            },
            _ => return Taken::TooLate,
        }
        Taken::Done
    }

    fn take_outcome(&mut self, fx: &mut Effects, call: ExecutionId, outcome: ToolOutcome) -> Taken {
        let Some(Progress::Running { cancelled, .. }) = self.live.work.get(&call) else {
            // Nobody would know what it has left behind.
            let mut known = self.state.carried.background.iter();
            if outcome.background.is_some() && !known.any(|it| it.call == call) {
                fx.actions.push(Action::EndBackground { call });
            }
            return Taken::TooLate;
        };
        let cancelled = *cancelled;
        let background = outcome.background;
        let note = match cancelled {
            // It had just let go of it.
            _ if background.is_some() => None,
            None => None,
            Some(Cancelled::ByUser) => Some(words::CANCELLED_BY_USER),
            Some(Cancelled::ForRestart) => Some(words::INTERRUPTED),
        };
        let mut parts = outcome.parts;
        if let Some(note) = note {
            parts.push(Part::Text(note.to_owned()));
        } else if parts.is_empty() {
            parts.push(Part::Text(words::NO_OUTPUT.to_owned()));
        }
        let missing = self.missing_changes(call);
        parts.splice(..0, missing.map(Part::Text));
        let instructions = self.tell_instructions(call, outcome.instructions, &mut parts);
        let end = match note {
            Some(_) => CallEnd::Cancelled,
            None => CallEnd::Finished,
        };
        self.end_call(
            fx,
            CallEnded {
                call,
                end,
                is_error: outcome.is_error || note.is_some(),
                parts,
                details: outcome.details,
                pictures: Vec::new(),
                state: outcome.state,
                by: None,
                background,
                instructions,
                left_out: LeftOut::default(),
            },
        );
        if background.is_some() {
            fx.events.push(Event::BackgroundChanged);
            if let Some(Cancelled::ByUser) = cancelled {
                self.end_background(fx, call, Stopped::ByUser);
            }
        }
        Taken::Done
    }

    fn take_background_end(
        &mut self,
        fx: &mut Effects,
        call: ExecutionId,
        outcome: ToolOutcome,
    ) -> Taken {
        let why = self.live.stopping.remove(&call);
        let mut all = self.state.carried.background.iter();
        let Some(ended) = all.find(|it| it.call == call).cloned() else {
            return Taken::TooLate;
        };
        let mut parts = outcome.parts;
        let because = why.and_then(words::stopped_because);
        parts.extend(because.map(|text| Part::Text(text.into())));
        if parts.is_empty() {
            parts.push(Part::Text(words::ended_in_background(&ended.title)));
        }
        let delivery = match (ended.kind, why) {
            (_, Some(Stopped::ByAgent)) => None,
            // If the user has stopped it, they're here, and say themselves how it goes on.
            (_, Some(Stopped::ByUser | Stopped::Archived | Stopped::NoRight))
            | (Background::Server, _) => Some(Delivery::Note),
            (Background::Task, None | Some(Stopped::Forgotten | Stopped::HostEnds)) => {
                Some(Delivery::Wake)
            }
        };
        let end = match why {
            Some(_) => CallEnd::Cancelled,
            None => CallEnd::Finished,
        };
        let note = delivery.map(|delivery| (delivery, parts));
        self.settle_background(fx, ended, (end, why), outcome.details, note);
        Taken::Done
    }

    /// Saves the end of something in the background, together with what the agent has to know.
    fn settle_background(
        &mut self,
        fx: &mut Effects,
        ended: InBackground,
        (end, why): (CallEnd, Option<Stopped>),
        details: Value,
        note: Option<(Delivery, Vec<Part>)>,
    ) {
        let (call, by, work) = (ended.call, ended.right_of_turn(), ended.work);
        let record = Record::BackgroundEnded {
            call,
            end,
            details: details.clone(),
        };
        self.save(fx, record);
        if let Some((delivery, parts)) = note {
            let wakes = delivery == Delivery::Wake;
            let note = Prompt {
                // The turn that it starts is still about the same work.
                by: by.filter(|_| wakes),
                work,
                ended: Some(Box::new(BackgroundEnd {
                    what: InBackground {
                        by: Vec::new(),
                        work: None,
                        ..ended
                    },
                    how: end,
                    why,
                    details,
                })),
                ..self.own_note(fx, delivery, parts)
            };
            self.save(fx, Record::PromptAccepted(note));
        }
        fx.events.push(Event::BackgroundChanged);
    }

    fn take_silence(&mut self, fx: &mut Effects, call: ExecutionId, parts: Vec<Part>) -> Taken {
        let is_it = |it: &&InBackground| it.call == call && it.kind == Background::Task;
        let task = self.background_to_keep().find(is_it);
        let (by, work) = match task {
            None => return Taken::TooLate,
            Some(task) if task.is_silent => return Taken::Already,
            Some(task) => (task.right_of_turn(), task.work),
        };
        let note = Prompt {
            by,
            work,
            silent: Some(call),
            ..self.own_note(fx, Delivery::Wake, parts)
        };
        self.save(fx, Record::PromptAccepted(note));
        fx.events.push(Event::BackgroundChanged);
        Taken::Done
    }

    /// Something that Sepulkit itself has to say.
    fn own_note(&mut self, fx: &Effects, delivery: Delivery, parts: Vec<Part>) -> Prompt {
        Prompt {
            id: self.ids.prompt(fx.now),
            message: UserMessage {
                author: Author::Sepulkit,
                parts,
            },
            delivery,
            model: None,
            extra: Value::Null,
            work: None,
            from_agent: false,
            by: None,
            ended: None,
            silent: None,
            missing: None,
        }
    }

    fn end_background(&mut self, fx: &mut Effects, call: ExecutionId, why: Stopped) -> Taken {
        if !self.background_to_keep().any(|it| it.call == call) {
            return Taken::Already;
        }
        self.live.stopping.insert(call, why);
        fx.actions.push(Action::EndBackground { call });
        Taken::Done
    }

    /// Says that this call has run without changes that the same reply wanted to make before it.
    fn missing_changes(&self, id: ExecutionId) -> Option<String> {
        let calls = &self.state.calls;
        let at = calls.iter().position(|call| call.id == id)?;
        let is_one_of = |call: &PlannedCall, tools: [&str; 2]| tools.contains(&&*call.call.name);
        if !is_one_of(&calls[at], COMMANDS) {
            return None;
        }
        let failed = calls[..at].iter().filter(|call| match &call.phase {
            // If nobody knows whether it was made, its own result says so.
            Phase::Ended(ended) if ended.end == CallEnd::Unknown => false,
            Phase::Ended(ended) => ended.is_error && is_one_of(call, CHANGES),
            _ => false,
        });
        let mut files = Vec::new();
        for file in failed.flat_map(|call| files_of(&call.call)) {
            if !files.contains(&file) {
                files.push(file);
            }
        }
        (!files.is_empty()).then(|| words::without_changes(&files))
    }

    /// Adds to what a call has returned that there are more instructions where it was at work. Returns
    /// those that the agent hasn't known until now.
    fn tell_instructions(
        &self,
        id: ExecutionId,
        mut found: Vec<Instructions>,
        parts: &mut Vec<Part>,
    ) -> Vec<String> {
        let known = self.state.stretch.as_ref().map(|head| &head.instructions);
        found.retain(|it| !known.is_some_and(|known| known.contains(&it.file)));
        let news = |are_users: bool| {
            let news = found
                .iter()
                .filter(|it| it.is_news && it.is_users == are_users);
            let news: Vec<&str> = news.map(|it| &*it.file).collect();
            (!news.is_empty()).then(|| words::more_instructions(&news, are_users))
        };
        let news = [news(true), news(false)].into_iter().flatten();
        let mut calls = self.state.calls.iter();
        let is_command = |call: &PlannedCall| COMMANDS.contains(&&*call.call.name);
        // The end of an output says how the command has ended. Users see that line if it has failed.
        let place = match calls.find(|call| call.id == id).is_some_and(is_command) {
            true => 0,
            false => parts.len(),
        };
        parts.splice(place..place, news.map(Part::Text));
        found.into_iter().map(|it| it.file).collect()
    }

    fn interrupt(&mut self, fx: &mut Effects) {
        if let (Some(turn), Some(asking)) = (self.turn(), self.live.asking.take()) {
            let id = asking.draft.request;
            fx.actions.push(Action::Abort { id });
            fx.events.extend(asking.draft.drop_all(turn));
        }
        let refreshing = self.live.refreshing.take();
        fx.actions
            .extend(refreshing.map(|it| Action::Abort { id: it.id }));
        self.stop_consulting(fx);
        self.cancel_calls(fx, Cancelled::ForRestart);
    }

    fn stop_consulting(&mut self, fx: &mut Effects) {
        let consulting = self.live.consulting.take();
        fx.actions.extend(consulting.map(|id| Action::Abort { id }));
    }

    fn cancel_calls(&mut self, fx: &mut Effects, why: Cancelled) {
        // In the order of the calls, because the order of a map isn't repeatable.
        let calls: Vec<ExecutionId> = self.state.calls.iter().map(|call| call.id).collect();
        for call in calls {
            self.cancel_call(fx, call, why);
        }
    }

    fn cancel_call(&mut self, fx: &mut Effects, call: ExecutionId, why: Cancelled) {
        if let Some(Progress::Running { cancelled, .. }) = self.live.work.get_mut(&call) {
            match cancelled {
                None => fx.actions.push(Action::Cancel { call }),
                // It already ends for a restart, but that wouldn't end what it leaves in the background.
                Some(Cancelled::ForRestart) => {}
                Some(Cancelled::ByUser) => return,
            }
            *cancelled = Some(why);
        }
    }

    fn detach_call(&mut self, fx: &mut Effects, call: ExecutionId) {
        if let Some(Progress::Running {
            cancelled: None,
            is_detached,
        }) = self.live.work.get_mut(&call)
            && !std::mem::replace(is_detached, true)
        {
            fx.actions.push(Action::Detach { call });
        }
    }

    // What to do now.

    fn advance(&mut self, fx: &mut Effects) {
        let wait = loop {
            if let Next::Wait(until) = self.next(fx) {
                break until;
            }
        };
        self.make_way_in_reply(fx);
        let refresh = self.refresh(fx);
        let wake = wait.into_iter().chain(refresh).min();
        // On hold, nothing has a time. But afterwards, the last one is still right.
        let is_known = wake.is_some() || !self.live.held;
        if self.live.wake != wake && is_known {
            self.live.wake = wake;
            fx.actions.push(Action::Wake { at: wake });
        }
    }

    fn next(&mut self, fx: &mut Effects) -> Next {
        let Some(turn) = self.state.carried.turn.clone() else {
            if self.live.held {
                return Next::Wait(None);
            }
            return match self.state.next_prompt().cloned() {
                Some(prompt) => match self.gathers_until(fx.now, &prompt) {
                    Some(until) => Next::Wait(Some(until)),
                    None => self.start_turn(fx, prompt),
                },
                None => Next::Wait(None),
            };
        };
        if let Some(since) = turn.stop {
            return self.wind_down(fx, &turn, since);
        }
        if !self.state.calls.is_empty() {
            return match self.state.next_steering() {
                Some(_) => self.make_way(fx),
                None => self.work_on_calls(fx),
            };
        }
        if self.live.held || self.live.asking.is_some() || self.live.consulting.is_some() {
            return Next::Wait(None);
        }

        // The step has ended.
        if let Some(prompt) = self.state.next_steering().cloned() {
            if !self.state.fresh.is_ending {
                self.note(fx, turn.id, words::NOT_DONE, NoteReason::Steered);
            }
            self.end_turn(fx, TurnEnd::Steered);
            return self.start_turn(fx, prompt);
        }
        if self.state.ends_with_made_way() {
            // Whatever it was for, somebody has taken it back in the meantime.
            self.note(fx, turn.id, words::GO_ON, NoteReason::Steered);
        }
        if self.state.fresh.is_ending {
            if self.wants_to_consult() {
                return self.consult(fx);
            }
            self.end_turn(fx, TurnEnd::Completed);
            return Next::Again;
        }
        if let Some(work) = turn.work
            && let Some(message) = self.live.halted.get(&work)
        {
            self.fail_turn(fx, FailureKind::Limit, message.clone());
            return Next::Again;
        }
        let limits = &self.setup.limits;
        let streak = &self.state.carried.streak;
        if streak.failures >= limits.end_after {
            let message = words::gave_up_repeating(&streak.tool, streak.failures);
            self.fail_turn(fx, FailureKind::Repeating, message);
            return Next::Again;
        }
        if self.state.carried.cut_off > MOST_CUT_OFF {
            let message = words::GAVE_UP_CUT_OFF.to_owned();
            self.fail_turn(fx, FailureKind::OutputLimit, message);
            return Next::Again;
        }
        if let Some(wait) = self.state.carried.trouble.wait
            && !is_over(fx.now, wait.since, wait.until)
        {
            return Next::Wait(Some(wait.until));
        }
        if streak.calls >= limits.hint_after && !streak.hinted {
            let failing = streak.failures >= limits.hint_after;
            let hint = words::repeating(&streak.tool, streak.calls, failing);
            self.note(fx, turn.id, hint, NoteReason::Repeating);
        }
        if self.wants_to_consult() {
            return self.consult(fx);
        }
        self.take_notes(fx, turn.id);
        self.tell_who_is_asked(fx, turn.id);
        self.ask(fx, turn.id)
    }

    /// Each turn costs a request. So when the first of several things has ended, the others get a moment
    /// to come along.
    fn gathers_until(&self, now: Timestamp, prompt: &Prompt) -> Option<Timestamp> {
        let since = time_of(prompt.id.0).filter(|_| prompt.delivery == Delivery::Wake)?;
        let until = since + self.setup.limits.gather;
        (!is_over(now, since, until)).then_some(until)
    }

    fn start_turn(&mut self, fx: &mut Effects, prompt: Prompt) -> Next {
        if let Some(model) = prompt.model {
            self.use_model(fx, model);
        }
        let model = self.state.carried.model.clone();
        self.save(
            fx,
            Record::TurnStarted {
                turn: prompt.id,
                message: prompt.message.clone(),
                model: model.model.clone(),
                effort: model.effort.clone(),
                extra: prompt.extra.clone(),
                work: prompt.work,
            },
        );
        let goes_on_from = match (&prompt.ended, prompt.silent) {
            (Some(ended), _) => ended.what.turn,
            (None, Some(call)) => {
                let silent = self.background().iter().find(|it| it.call == call);
                silent.and_then(|it| it.turn)
            }
            (None, None) => None,
        };
        fx.events.push(Event::TurnStarted {
            turn: prompt.id,
            at: fx.now,
            message: prompt.message,
            model,
            extra: prompt.extra,
            work: prompt.work,
            goes_on_from,
            waited: fx.arrived != Some(prompt.id) && !prompt.delivery.is_note(),
        });
        if let Some(message) = prompt.missing {
            self.fail_turn(fx, FailureKind::Missing, message);
        } else if self.last_thoughts().is_some() {
            self.note(fx, prompt.id, words::ABOUT_RESULTS, NoteReason::Steered);
        }
        Next::Again
    }

    /// The user has stopped the turn. It ends once everything that runs has stopped.
    fn wind_down(&mut self, fx: &mut Effects, turn: &RunningTurn, since: Timestamp) -> Next {
        if let Some(asking) = self.live.asking.take() {
            let request = asking.draft.request;
            fx.actions.push(Action::Abort { id: request });
            if asking.purpose == Purpose::Reply {
                // The user may have chosen another one since then.
                let asked = self.state.whom.last().map(|asked| asked.model.clone());
                let model = asked.unwrap_or_else(|| self.state.carried.model.model.clone());
                let (said, events) = asking.draft.cut_short(turn.id, fx.now, model);
                fx.events.extend(events);
                if let Some(said) = said {
                    self.save(
                        fx,
                        Record::CutShort {
                            request,
                            reply: said.reply,
                            thinking: said.thinking,
                            pictures: said.pictures,
                        },
                    );
                }
            }
        }

        self.stop_consulting(fx);
        self.cancel_calls(fx, Cancelled::ByUser);
        let until = since + self.setup.limits.stop_grace;
        let gives_up = is_over(fx.now, since, until);
        let mut runs = false;
        for planned in self.open_calls() {
            match planned.phase {
                Phase::Ended(_) => {}
                Phase::Started { .. } if !gives_up => runs = true,
                Phase::Started { .. } => {
                    let text = words::UNRESPONSIVE.to_owned();
                    self.end_unrun_call(fx, planned.id, CallEnd::Unknown, text);
                }
                _ => {
                    let text = words::NOT_STARTED.to_owned();
                    self.end_unrun_call(fx, planned.id, CallEnd::Skipped, text);
                }
            }
        }
        if runs {
            return Next::Wait(Some(until));
        }
        self.note(fx, turn.id, words::STOPPED, NoteReason::Stopped);
        let end = match turn.is_taken_back {
            true => TurnEnd::TakenBack,
            false => TurnEnd::Stopped,
        };
        self.end_turn(fx, end);
        Next::Again
    }

    /// Somebody has something new to say, and that may be about the very next call. So nothing begins
    /// any more. What's running goes on in the background, or comes to its end if it can't do that.
    fn make_way(&mut self, fx: &mut Effects) -> Next {
        let mut runs = false;
        for planned in self.open_calls() {
            match planned.phase {
                Phase::Started { .. } => {
                    runs = true;
                    self.detach_call(fx, planned.id);
                }
                // Whoever writes something new instead of answering has answered.
                Phase::Asked { .. } => {
                    let text = words::NOT_ANSWERED.to_owned();
                    self.end_unrun_call(fx, planned.id, CallEnd::Skipped, text);
                }
                _ => {}
            }
        }
        // Until the prompt can start, somebody may take it back. Then the rest is still right.
        if runs || self.live.held {
            return Next::Wait(None);
        }
        for planned in self.open_calls() {
            let text = words::OVERTAKEN.to_owned();
            self.end_unrun_call(fx, planned.id, CallEnd::Skipped, text);
        }
        Next::Again
    }

    /// The same for what the model is writing: it finishes the piece that it's at. Until then, somebody
    /// may take the prompt back, and then it goes on as if nothing had happened.
    fn make_way_in_reply(&mut self, fx: &mut Effects) {
        let is_wanted = self.state.next_steering().is_some();
        if let Some(asking) = &mut self.live.asking
            && let Some(makes_way) = &mut asking.makes_way
            && *makes_way != is_wanted
        {
            *makes_way = is_wanted;
            let id = asking.draft.request;
            fx.actions.push(Action::MakeWay { id, is_wanted });
        }
    }

    /// Goes through the calls of the last reply in their order. Those that only read run side by
    /// side. All others run alone, after everything before them and before everything after them.
    fn work_on_calls(&mut self, fx: &mut Effects) -> Next {
        let wait = Next::Wait(None);
        let mut reading = 0;
        for planned in self.open_calls() {
            let (about, approved) = match planned.phase {
                Phase::Ended(_) => continue,
                Phase::Started { about, .. } if about.read_only => {
                    reading += 1;
                    continue;
                }
                Phase::Started { .. } | Phase::Asked { .. } => return wait,
                Phase::Approved { about, reason, .. } => (about, Some(reason)),
                Phase::Planned => {
                    if self.live.held {
                        return wait;
                    }
                    // Only now, because the calls before it could have changed the answer.
                    match self.live.work.get(&planned.id) {
                        None => return self.check(fx, &planned),
                        Some(Progress::Checked(check)) => {
                            let about = About {
                                title: check.title.clone(),
                                read_only: check.read_only,
                            };
                            if let Some(reason) = check.needs_approval.clone() {
                                let details = check.details.clone();
                                self.want_approval(fx, planned.id, about, reason, details);
                                return match self.live.allows_all {
                                    Some(_) => Next::Again,
                                    None => wait,
                                };
                            }
                            (about, None)
                        }
                        Some(_) => return wait,
                    }
                }
            };
            let must_wait = match about.read_only {
                true => reading >= self.setup.limits.parallel_calls.max(1),
                false => reading > 0,
            };
            if must_wait || self.live.held {
                return wait;
            }
            let read_only = about.read_only;
            if !self.start_call(fx, &planned.call, planned.id, about, approved) {
                return Next::Again;
            }
            if !read_only {
                return wait;
            }
            reading += 1;
        }
        match self.state.calls.is_empty() {
            true => Next::Again,
            false => wait,
        }
    }

    fn check(&mut self, fx: &mut Effects, planned: &PlannedCall) -> Next {
        let Some(work) = self.work(planned.id, &planned.call, None, None) else {
            let text = words::TOOL_IS_GONE.to_owned();
            self.end_unrun_call(fx, planned.id, CallEnd::NotRun, text);
            return Next::Again;
        };
        self.live.work.insert(planned.id, Progress::Checking);
        fx.actions.push(Action::Check(work));
        Next::Wait(None)
    }

    /// `None` if the call can't run, because the tool was there when the model got the list, but
    /// isn't any more.
    fn work(
        &self,
        id: ExecutionId,
        call: &ToolCall,
        about: Option<&About>,
        approved: Option<String>,
    ) -> Option<Work> {
        let mut tools = self.setup.tools.iter();
        tools.find(|tool| tool.name == call.name)?;
        Some(Work {
            call: id,
            request: self.state.answered.as_ref()?.request,
            tool: call.name.clone(),
            arguments: parse_arguments(&call.arguments).ok()?,
            state: self.state.carried.tool_states.get(&call.name).cloned(),
            approved,
            title: about.map(|about| about.title.clone()).unwrap_or_default(),
            read_only: about.is_some_and(|about| about.read_only),
        })
    }

    fn want_approval(
        &mut self,
        fx: &mut Effects,
        id: ExecutionId,
        about: About,
        reason: String,
        details: Value,
    ) {
        self.live.work.remove(&id);
        self.save(
            fx,
            Record::ApprovalWanted {
                call: id,
                title: about.title,
                read_only: about.read_only,
                reason,
                details,
            },
        );
        match self.live.allows_all {
            // Nobody sees a question that has its answer already.
            Some(by) => self.save(fx, Record::Approved { call: id, by }),
            None => self.show_call(fx, id),
        }
    }

    fn start_call(
        &mut self,
        fx: &mut Effects,
        call: &ToolCall,
        id: ExecutionId,
        about: About,
        approved: Option<String>,
    ) -> bool {
        let Some(work) = self.work(id, call, Some(&about), approved) else {
            let text = words::TOOL_IS_GONE.to_owned();
            self.end_unrun_call(fx, id, CallEnd::NotRun, text);
            return false;
        };
        self.save(
            fx,
            Record::CallStarted {
                call: id,
                title: about.title,
                read_only: about.read_only,
            },
        );
        let progress = Progress::Running {
            cancelled: None,
            is_detached: false,
        };
        self.live.work.insert(id, progress);
        self.show_call(fx, id);
        fx.actions.push(Action::Run(work));
        true
    }

    /// What others are waiting for gets turns of its own.
    fn take_notes(&mut self, fx: &mut Effects, turn: PromptId) {
        let work = self.work_of_turn();
        let waiting = self.state.carried.waiting.iter();
        let notes = waiting.filter(|prompt| match prompt.delivery {
            Delivery::Note => true,
            Delivery::Wake => work == Some(prompt.work),
            Delivery::Steer | Delivery::Queue => false,
        });
        for note in notes.cloned().collect::<Vec<_>>() {
            let why = match (&note.ended, note.silent) {
                (None, None) => NoteReason::Prompt,
                _ => NoteReason::Background,
            };
            // It has waited for that with a command, which says the same.
            if why == NoteReason::Background && self.state.is_in_results(&note.message) {
                self.save(fx, Record::PromptRemoved { id: note.id });
                fx.events.push(Event::BackgroundChanged);
                continue;
            }
            self.tell(fx, turn, Some(note.id), note.message, why);
        }
    }

    /// Sends the last request once more if it's [time](keep::due). Otherwise returns when it will be.
    fn refresh(&mut self, fx: &mut Effects) -> Option<Timestamp> {
        let running = self.live.asking.as_ref();
        let turn = match self.state.stretch.as_ref()?.short_cache {
            // After a summary, nothing of the conversation is in the cache anyway.
            true if running.is_some_and(|it| it.purpose != Purpose::Reply) => return None,
            true => Some(self.at_work()?),
            false if !self.live.keeps_cache || running.is_some() => return None,
            false => None,
        };
        if self.live.held || self.live.refreshing.is_some() {
            return None;
        }
        let running = running.map(|asking| asking.draft.request);
        let (trust, size_of) = (self.trust_before(), &*self.live.sizes.0);
        let due = keep::due(&self.state, &self.setup, trust, size_of, running, fx.now)?;
        if due.at > fx.now {
            return Some(due.at);
        }
        let Answered {
            messages, asked, ..
        } = due.last;
        let (history, whom) = (&self.state.history[..messages], &self.state.whom[..asked]);
        let request = ModelRequest {
            // Without any, some servers refuse it.
            max_output_tokens: Some(1),
            ..self.request(history, whom)?
        };
        let id = self.ids.request(fx.now);
        let again = due.last.request;
        self.save(fx, Record::Refreshing { request: id, again });
        self.live.refreshing = Some(Refreshing { id, turn });
        let until = due.end;
        fx.actions.push(Action::Refresh { id, request, until });
        None
    }

    fn ask(&mut self, fx: &mut Effects, turn: PromptId) -> Next {
        // Most other models can't read what this one was thinking.
        let model = &self.state.carried.model.model;
        let replies = made_way(&self.state.history).map(|(_, reply)| reply);
        let others = replies.filter(|reply| reply.model != *model);
        if words::last_thoughts(others).is_some()
            && let Some(thoughts) = self.last_thoughts()
        {
            self.tell(fx, turn, None, thoughts, NoteReason::LastThought);
        }

        let (trust, size_of) = (self.trust_before(), &*self.live.sizes.0);
        let telling = self.live.telling.as_ref();
        let plan = context::plan(&self.state, &self.setup, trust, size_of, telling, fx.now);
        let (purpose, history) = match plan {
            Plan::Ask => (Purpose::Reply, self.state.history.clone()),
            Plan::Summarise(history, until) => {
                fx.events.push(Event::Summarising { turn });
                (Purpose::Summary(until), history)
            }
            Plan::Start(stretch) => {
                self.start_stretch(fx, turn, *stretch);
                return Next::Again;
            }
        };
        let whom = self.whom(fx, purpose, &history);
        let Some(mut request) = self.request(&history, &whom) else {
            return Next::Wait(None);
        };
        let mut whole = self.live.whole.iter().chain(&self.live.suspected);
        let can_make_way = purpose == Purpose::Reply && !whole.any(|model| *model == request.model);
        if can_make_way {
            request.expected = context::expected(&self.state, fx.now);
        }
        let id = self.ids.request(fx.now);
        self.live.asking = Some(Asking {
            purpose,
            model: request.model.clone(),
            draft: Draft::new(id),
            makes_way: can_make_way.then_some(false),
        });
        fx.actions.push(Action::Ask { id, request });
        Next::Wait(None)
    }

    /// Who was asked in this stretch, and at the end who gets this request.
    fn whom(&mut self, fx: &mut Effects, purpose: Purpose, history: &[Arc<Message>]) -> Vec<Asked> {
        let model = &self.state.carried.model;
        let now = Asked {
            from: 0,
            model: model.model.clone(),
            effort: model.effort.clone(),
        };
        if purpose != Purpose::Reply && history.len() == 1 {
            // The model is only told what has happened, so that's a conversation of its own.
            return vec![now];
        }
        let is_same = |last: &Asked| last.model == now.model && last.effort == now.effort;
        if !self.state.whom.last().is_some_and(is_same) {
            let Asked { model, effort, .. } = now;
            self.save(fx, Record::Asked { model, effort });
        }
        let mut whom = self.state.whom.clone();
        if purpose != Purpose::Reply {
            // It has what the last request had, but not the reply, and then the instruction.
            let instruction = history.len() - 1;
            for asked in &mut whom {
                asked.from = asked.from.min(instruction);
            }
        }
        whom
    }

    /// A request to the last one of these, with the start of this stretch.
    fn request(&self, history: &[Arc<Message>], whom: &[Asked]) -> Option<ModelRequest> {
        let head = self.state.stretch.as_ref()?;
        let now = whom.last()?;
        Some(ModelRequest {
            model: now.model.clone(),
            effort: now.effort.clone(),
            asked: match whom {
                [_] => Vec::new(),
                _ => whom.to_vec(),
            },
            system: head.system.clone(),
            tools: head.tools.clone(),
            history: context::readable(history, &self.state.carried.model),
            started_with: head.messages.min(history.len()),
            cache_key: self.session.to_string(),
            max_output_tokens: None,
            once: false,
            short_cache: head.short_cache,
            expected: Expected::default(),
        })
    }

    // Small steps that several of the above need.

    /// The only way to change the state.
    fn save(&mut self, fx: &mut Effects, record: Record) {
        self.state.apply(fx.now, &record);
        fx.records.push(Entry { at: fx.now, record });
    }

    /// Calls that were running when Sepulkit died. They're never run again.
    fn settle_lost_calls(&mut self, fx: &mut Effects) {
        for planned in self.open_calls() {
            if let Phase::Started { about, .. } = planned.phase {
                let text = words::lost(about.read_only);
                self.end_unrun_call(fx, planned.id, CallEnd::Unknown, text);
            }
        }
    }

    /// What went on in the background when the last host ended, and is gone. It's never started again,
    /// either.
    fn settle_lost_background(&mut self, fx: &mut Effects, alive: &[ExecutionId]) {
        let mut lost = self.state.carried.background.clone();
        lost.retain(|it| !alive.contains(&it.call));
        for lost in lost {
            let delivery = match lost.kind {
                Background::Server => Delivery::Note,
                Background::Task => Delivery::Wake,
            };
            let text = words::lost_in_background(&lost.title, lost.kind);
            let note = Some((delivery, vec![Part::Text(text)]));
            self.settle_background(fx, lost, (CallEnd::Unknown, None), Value::Null, note);
        }
    }

    fn start_stretch(&mut self, fx: &mut Effects, turn: PromptId, stretch: Stretch) {
        self.live.telling = None;
        let item = Item::fresh_stretch(&stretch);
        self.save(fx, Record::StretchStarted(Box::new(stretch)));
        let event = item.map(|item| Event::ItemAdded { turn, item });
        fx.events.extend(event);
    }

    fn end_turn(&mut self, fx: &mut Effects, end: TurnEnd) {
        let Some(turn) = self.state.carried.turn.clone() else {
            return;
        };
        self.save(
            fx,
            Record::TurnEnded {
                turn: turn.id,
                end: end.clone(),
            },
        );
        fx.events.push(Event::TurnEnded {
            turn: turn.id,
            end,
            took: fx.now.since(turn.started),
        });
    }

    fn fail_turn(&mut self, fx: &mut Effects, kind: FailureKind, message: String) {
        self.end_turn(fx, TurnEnd::Failed(Failure { kind, message }));
    }

    fn note(&mut self, fx: &mut Effects, turn: PromptId, text: impl Into<String>, why: NoteReason) {
        self.tell(fx, turn, None, words::note(text), why);
    }

    fn tell(
        &mut self,
        fx: &mut Effects,
        turn: PromptId,
        prompt: Option<PromptId>,
        message: UserMessage,
        why: NoteReason,
    ) {
        self.save(
            fx,
            Record::Noted {
                prompt,
                message: message.clone(),
                why,
            },
        );
        let item = Item::Note { message, why };
        fx.events.push(Event::ItemAdded { turn, item });
    }

    /// A copy, but not of those that have ended, because their outputs can be large.
    fn open_calls(&self) -> Vec<PlannedCall> {
        let is_open = |call: &&PlannedCall| !matches!(call.phase, Phase::Ended(_));
        self.state.calls.iter().filter(is_open).cloned().collect()
    }

    fn find_call(&self, id: ExecutionId) -> Option<&PlannedCall> {
        self.state.calls.iter().find(|call| call.id == id)
    }

    /// Ends a call that has no outcome of its own.
    fn end_unrun_call(&mut self, fx: &mut Effects, call: ExecutionId, end: CallEnd, text: String) {
        self.end_call(fx, CallEnded::unrun(call, end, text));
    }

    fn end_call(&mut self, fx: &mut Effects, ended: CallEnded) {
        self.live.work.remove(&ended.call);
        let (Some(turn), Some(planned)) = (self.turn(), self.find_call(ended.call)) else {
            return;
        };
        let mut call = show(planned);
        call.end(fx.now, ended.clone());
        self.save(fx, Record::CallEnded(ended));
        fx.events.push(Event::CallChanged { turn, call });
    }

    fn show_call(&self, fx: &mut Effects, id: ExecutionId) {
        if let (Some(turn), Some(planned)) = (self.turn(), self.find_call(id)) {
            let call = show(planned);
            fx.events.push(Event::CallChanged { turn, call });
        }
    }

    fn show_usage(&self, fx: &mut Effects, turn: PromptId) {
        let usage = self.state.carried.usage;
        fx.events.push(Event::UsageChanged { turn, usage });
    }
}

/// Only for calls that haven't ended.
fn show(planned: &PlannedCall) -> Call {
    let mut call = Call::planned(planned.id, &planned.call);
    call.asked.clone_from(&planned.asked);
    let (about, state) = match &planned.phase {
        Phase::Planned | Phase::Ended(_) => return call,
        Phase::Asked { about, reason } => {
            let reason = reason.clone();
            (about, CallState::NeedsApproval { reason })
        }
        Phase::Approved { about, .. } => (about, CallState::Approved),
        Phase::Started {
            about,
            since,
            approved,
            ..
        } => {
            let (since, approved) = (*since, *approved);
            (about, CallState::Running { since, approved })
        }
    };
    call.title = Some(about.title.clone());
    call.state = state;
    call
}

fn parse_arguments(arguments: &str) -> Result<Value, String> {
    // Some models write nothing if there's nothing to say.
    if arguments.trim().is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    match serde_json::from_str(arguments) {
        Ok(arguments @ Value::Object(_)) => Ok(arguments),
        Ok(_) => Err("it's something else".into()),
        Err(error) => Err(error.to_string()),
    }
}

/// Which files a change is about, as the model has written them. One call can have several.
fn files_of(call: &ToolCall) -> Vec<String> {
    let arguments = parse_arguments(&call.arguments).unwrap_or_default();
    let changes = arguments["changes"].as_array().into_iter().flatten();
    let paths = iter::once(&arguments).chain(changes);
    let paths = paths.filter_map(|it| it["path"].as_str());
    let files: Vec<_> = paths.map(|path| context::shorten(path, 300)).collect();
    match files.is_empty() {
        true => vec!["a file".into()],
        false => files,
    }
}

fn is_over(now: Timestamp, since: Timestamp, until: Timestamp) -> bool {
    now >= until || now + CLOCK_TOLERANCE < since
}
