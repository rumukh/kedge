//! A host, its clients and everything that can go wrong around them, on a simulated clock.

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    time::Duration,
};

use sepulkit_core::{
    agent::{
        Action, Agent, CallState, Changed, Decision, Delivery, Event, FailureKind, InBackground,
        Input, Item, Limits, ModelChoice, NoteReason, Output, Prompt, Record, Refusal, Setup,
        Status, Stopped, Taken, Turn, TurnEnd, Work,
    },
    id::{ExecutionId, GrantId, PromptId, RequestId},
    message::{AssistantMessage, Author, Part, Usage, UserMessage},
    model::{ModelErrorKind, ReplyEvent},
    time::Timestamp,
    tool::Background,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    checks::{Checks, Client},
    disk::{Disk, SavedSession, knows_it_late, times_kept, what_has_changed},
    fakes::{self, Kinds, Model, Rng, Slow},
};

/// In milliseconds since the start.
pub type Time = u64;

const START: u64 = 1_800_000_000_000;
/// Another device, which may get lost one day.
const DEVICE: GrantId = GrantId(Uuid::from_u128(7));
/// One that never does.
const OTHER_DEVICE: GrantId = GrantId(Uuid::from_u128(8));

/// More than any run needs, so something goes round in circles.
const MOST_HAPPENINGS: u64 = 50_000;

pub struct World<D: Disk> {
    rng: Rng,
    now: Time,
    /// How long the breaks have been. They aren't in `now`, so everything that had to happen then
    /// comes late, as if the PC had slept.
    slept: Time,
    /// How far the wall clock is off.
    clock: i64,
    clock_was_set: bool,
    future: BinaryHeap<Reverse<(Time, u64)>>,
    happenings: HashMap<u64, Happening>,
    count: u64,

    host: Option<Host<D::Session>>,
    /// Goes after the host, which has it open.
    disk: D,
    /// How many hosts there were.
    life: u32,
    version: u64,
    tools: u64,
    limits: Limits,
    /// The session starts with this one.
    first_model: ModelChoice,
    /// The state of the last host when it ended, if it wasn't in the middle of a call.
    last_state: Option<Value>,
    was_unfinished: bool,
    /// All calls that this host has run, and what it has taken over.
    commands: HashMap<ExecutionId, Command>,
    /// What moves on to the next host.
    alive: Vec<ExecutionId>,
    /// Replies that can end early.
    ways: HashMap<RequestId, Way>,

    /// How often the host dies before or after it saves something, in percent.
    deaths: u64,
    model: Model,
    /// Only agents and automations write something.
    is_delegated: bool,
    wishes: Vec<Wish>,
    client: Client,
    /// These have used something after their end, because of a command in the background.
    paid_later: HashSet<PromptId>,
    /// How many records the checks have seen.
    seen: usize,
    pub checks: Checks,
    calm: bool,
    /// Somebody looks after the session until everything is done. One is enough, and it's over sooner.
    is_nursed: bool,
    pub trace: Option<Vec<String>>,
    /// Also compares the inside of an agent before and after a restart.
    pub looks_inside: bool,
}

struct Host<S> {
    session: S,
    held: bool,
    /// Requests that failed: when the next one may leave at the earliest, in [real
    /// time](World::real_time).
    not_before: Option<Time>,
    aborted: HashSet<RequestId>,
    /// Somebody has decided about it, whether it has begun or not.
    has_handover: bool,
}

/// A reply that a model is writing.
struct Way {
    /// When it can end, and what it is then.
    borders: Vec<(Time, AssistantMessage)>,
    /// How often somebody has changed their mind about that.
    changes: u32,
}

/// A tool at work.
struct Command {
    work: Work,
    /// Its call has returned, but it goes on.
    is_in_background: bool,
    is_over: bool,
}

#[derive(Debug)]
enum Happening {
    HostStarts,
    HostDies,
    /// Something that this host has started comes to its end.
    Report {
        life: u32,
        input: Box<Input>,
    },
    /// A reply ends early, unless somebody has changed their mind.
    MakesWay {
        life: u32,
        request: RequestId,
        changes: u32,
    },
    /// A command comes to its end, in whatever host it runs by then.
    Over {
        call: ExecutionId,
        is_partial: bool,
    },
    /// It goes on, but its call returns.
    LetsGo {
        call: ExecutionId,
        kind: Background,
    },
    /// It has done nothing for a long time, and may never end.
    IsSilent(ExecutionId),
    Wish(usize),
    Handover {
        life: u32,
        step: Handover,
    },
    ClockIsSet,
    /// Nobody may do anything any more from [`DEVICE`].
    DeviceIsLost,
    /// The user trusts the folder, or doesn't any more.
    TrustChanges,
    /// Nobody does anything for a long time.
    Break,
    /// No more trouble from here on.
    CalmsDown,
    /// Someone looks after the session until everything is done.
    Nurse,
    /// That was hours ago, and now the user asks something again.
    ComesBack,
    /// The computer is restarted while nobody is there.
    Restarts,
}

#[derive(Clone, Copy, Debug)]
enum Handover {
    Asked,
    Waiting { since: Time },
}

/// Something a client wants. It's sent until there's an answer.
#[derive(Debug)]
struct Wish {
    kind: WishKind,
    /// Decided when it's sent for the first time, and the same each time after that.
    input: Option<Input>,
    is_answered: bool,
    /// From which device it comes. `None` is the user at this computer.
    by: Option<GrantId>,
}

#[derive(Clone, Copy, Debug)]
enum WishKind {
    Prompt(Delivery),
    /// Changes, removes or reorders waiting prompts.
    ChangePrompt,
    RemovePrompt,
    OrderPrompts,
    Stop,
    /// Because of what it has cost.
    Halt,
    Resume,
    Model,
    /// To another folder.
    Move,
    /// Something that goes on in the background isn't needed any more.
    StopBackground,
    /// The first waiting prompt, to get a stopped session going.
    Start,
    /// The same prompt again, as if the answer had got lost.
    SendAgain,
}

impl<D: Disk> World<D> {
    pub fn new(seed: u64, disk: D) -> Self {
        let mut rng = Rng(seed);
        // In half of all worlds, the host knows its models.
        let (context, kinds) = match rng.percent(50) {
            true => (u64::MAX, Kinds::known(&mut rng)),
            false => {
                let context = rng.pick(&[1_500, 5_000, 20_000, 200_000]);
                (context, Kinds::unknown(&mut rng, context))
            }
        };
        let first_model = kinds.choose(&mut rng);
        // Long conversations are shorter here, too.
        let after_break = match kinds.are_known {
            true => rng.pick(&[3_000, 6_000]),
            false => context / 2,
        };
        let limits = Limits {
            context,
            after_break,
            kept_from: rng.pick(&[500, 3_000]),
            retries: rng.pick(&[1, 3, 8]),
            parallel_calls: rng.pick(&[1, 2, 8]),
            ..Limits::default()
        };
        let mut model = Model::new(Rng(rng.next()), kinds);
        model.has_images = D::HAS_IMAGES;
        let mut checks = Checks::default();
        checks.parallel_calls = limits.parallel_calls;
        checks.after_break = model.kinds.are_known.then_some(after_break);
        checks.promises = model.kinds.promises();
        checks.model.clone_from(&first_model.model);
        checks.has_short_cache = first_model.short_cache_minutes.is_some();
        let deaths = rng.pick(&[0, 1, 1]);
        // Mostly, what takes its time was started by another agent.
        let often = if model.kinds.slow.is_some() { 80 } else { 30 };
        let is_delegated = model.kinds.are_known && rng.percent(often);
        let mut world = Self {
            rng,
            now: 0,
            slept: 0,
            clock: 0,
            clock_was_set: false,
            future: BinaryHeap::new(),
            happenings: HashMap::new(),
            count: 0,
            host: None,
            disk,
            life: 0,
            version: 1,
            tools: 1,
            limits,
            first_model,
            last_state: None,
            was_unfinished: false,
            commands: HashMap::new(),
            alive: Vec::new(),
            ways: HashMap::new(),
            deaths,
            model,
            is_delegated,
            wishes: Vec::new(),
            client: Client::default(),
            paid_later: HashSet::new(),
            seen: 0,
            checks,
            calm: false,
            is_nursed: false,
            trace: None,
            looks_inside: true,
        };
        world.plan();
        world
    }

    fn plan(&mut self) {
        self.schedule(0, Happening::HostStarts);
        // With known models, it has to get too long for some of them.
        let is_long = self.model.kinds.are_known;
        // In some of the others, there's time between the prompts.
        let is_quiet = self.rng.percent(40);
        let end = match is_long || is_quiet {
            true if self.model.kinds.slow.is_some() => 4_000_000,
            true => 300_000,
            false => 60_000,
        };
        // An agent that waits for its tasks needs some peace.
        let is_busy = is_long && self.model.kinds.slow != Some(Slow::Tasks);
        for _ in 0..if is_busy { 10 } else { 2 } + self.rng.below(7) {
            let delivery = self.rng.pick(&[
                Delivery::Queue,
                Delivery::Queue,
                Delivery::Queue,
                Delivery::Steer,
                Delivery::Steer,
                Delivery::Note,
            ]);
            self.wish(end, WishKind::Prompt(delivery));
        }
        for _ in 0..self.rng.below(10) {
            let kind = self.rng.pick(&[
                WishKind::ChangePrompt,
                WishKind::RemovePrompt,
                WishKind::OrderPrompts,
                WishKind::Stop,
                WishKind::Stop,
                WishKind::Resume,
                WishKind::Model,
                WishKind::Move,
                WishKind::StopBackground,
                WishKind::StopBackground,
                WishKind::Start,
                WishKind::SendAgain,
            ]);
            self.wish(end, kind);
        }
        for _ in 0..if is_long { 4 } else { 0 } {
            self.wish(end, WishKind::Model);
        }
        // Most of them come too late or too early.
        for _ in 0..self.rng.below(12) {
            self.wish(end, WishKind::Halt);
        }
        for _ in 0..self.rng.below(4) {
            let time = self.rng.below(end);
            self.schedule(time, Happening::HostDies);
        }
        if self.rng.percent(15) {
            let time = self.rng.below(end);
            self.schedule(time, Happening::ClockIsSet);
        }
        // Without its prompts, a conversation doesn't get long enough.
        if !is_long && self.rng.percent(90) {
            let time = self.rng.below(end);
            self.schedule(time, Happening::DeviceIsLost);
        }
        for _ in 0..self.rng.below(4) {
            let time = self.rng.below(end);
            self.schedule(time, Happening::Break);
        }
        for _ in 0..self.rng.below(4) {
            let time = self.rng.below(end);
            self.schedule(time, Happening::TrustChanges);
        }
        self.schedule(end + 30_000, Happening::CalmsDown);
    }

    fn wish(&mut self, end: Time, kind: WishKind) {
        let by = self.somebody();
        self.wishes.push(Wish {
            kind,
            input: None,
            is_answered: false,
            by,
        });
        let time = self.rng.below(end);
        self.schedule(time, Happening::Wish(self.wishes.len() - 1));
    }

    fn somebody(&mut self) -> Option<GrantId> {
        self.rng
            .pick(&[None, None, Some(DEVICE), Some(DEVICE), Some(OTHER_DEVICE)])
    }

    /// Something that a host has started comes to its end.
    fn report(&mut self, after: Time, life: u32, input: Input) {
        let input = Box::new(input);
        self.schedule(after, Happening::Report { life, input });
    }

    fn schedule(&mut self, after: Time, happening: Happening) {
        self.count += 1;
        self.happenings.insert(self.count, happening);
        self.future.push(Reverse((self.now + after, self.count)));
    }

    fn note(&mut self, text: impl FnOnce() -> String) {
        if let Some(trace) = &mut self.trace {
            trace.push(format!("{:>7} {}", self.now, text()));
        }
    }

    fn real_time(&self) -> Time {
        self.now + self.slept
    }

    /// What the host reads from its clock.
    fn wall_clock(&self) -> Timestamp {
        Timestamp((START + self.real_time()).saturating_add_signed(self.clock))
    }

    fn setup(&self) -> Setup {
        let is_trusted = self.checks.is_trusted;
        fakes::setup(self.version, self.tools, is_trusted, self.limits.clone())
    }

    pub fn run(&mut self) {
        let mut happened = 0;
        while let Some(Reverse((time, number))) = self.future.pop() {
            self.now = time;
            let happening = self.happenings.remove(&number).unwrap();
            self.happen(happening);
            happened += 1;
            assert!(happened < MOST_HAPPENINGS, "it never comes to an end");
        }
        let host = self.host.as_ref().expect("no host at the end");
        let agent = host.session.agent();
        assert_eq!(agent.status(), Status::Idle);
        assert!(agent.is_at_rest() && !agent.is_unfinished());
        self.checks.end();
        let times = times_kept(&self.disk.log(0));
        assert_eq!(self.disk.times_kept(), times);
        let has_come_back = times.iter().filter(|it| it.next.is_some());
        self.checks.counts.came_back += has_come_back.count();
        let turns = std::mem::take(&mut self.client.turns);
        for turn in &turns {
            self.compare(turn);
        }
    }

    /// What a client has seen is what someone sees who opens the session now.
    fn compare(&self, seen: &Turn) {
        let mut seen = seen.clone();
        let mut saved = self.disk.turn(seen.head.id);
        for both in seen.items.iter().zip(&saved.items) {
            if let (Item::Changed(seen), Item::Changed(saved)) = both {
                let is_gone = seen.is_late && !saved.is_late;
                assert!(!is_gone, "what the host has found out later is gone");
            }
        }
        for item in seen.items.iter_mut().chain(&mut saved.items) {
            match item {
                Item::Call(call) => {
                    if let CallState::Ended(result) = &mut call.state {
                        result.leave_out_large();
                    }
                }
                // The host may have said more since then.
                Item::Changed(changed) => {
                    assert_eq!(changed.turn, seen.head.id);
                    (changed.is_late, changed.extra, changed.all) = (false, Value::Null, "".into());
                }
                _ => {}
            }
        }
        assert_eq!(seen, saved);
    }

    fn happen(&mut self, happening: Happening) {
        match happening {
            Happening::HostStarts => self.start_host(),
            Happening::HostDies => {
                if !self.calm {
                    self.kill_host();
                }
            }
            Happening::Report { life, input } => {
                if life == self.life && self.host.is_some() {
                    match *input {
                        Input::Spent { call, usage, .. } => self.has_spent(call, usage, *input),
                        Input::Refreshed { request, result } => {
                            let agent = self.host.as_ref().unwrap().session.agent();
                            let over = agent.earlier_turn_kept_by(request);
                            let over = over.map(|(turn, _)| turn);
                            self.pay_later(over, result.unwrap_or_default(), *input);
                        }
                        input => _ = self.deliver(input),
                    }
                }
            }
            Happening::MakesWay {
                life,
                request,
                changes,
            } => {
                if life == self.life && self.host.is_some() {
                    self.make_way(request, changes);
                }
            }
            Happening::Over { call, is_partial } => self.is_over(call, is_partial),
            Happening::LetsGo { call, kind } => self.let_go(call, kind),
            Happening::IsSilent(call) => self.is_silent(call),
            Happening::Wish(number) => self.grant(number),
            Happening::Handover { life, step } => {
                if life == self.life && self.host.is_some() {
                    self.hand_over(step);
                }
            }
            Happening::ClockIsSet => {
                self.clock += self.rng.pick(&[-86_400_000, -5_000, 5_000, 86_400_000]);
                self.clock_was_set = true;
                self.checks.clock_was_set = true;
                self.note(|| "the clock is set".into());
            }
            Happening::DeviceIsLost => {
                self.note(|| "a device is lost".into());
                self.checks.lost = Some(DEVICE);
                self.take_back();
            }
            Happening::TrustChanges => {
                self.checks.is_trusted ^= true;
                let is_trusted = self.checks.is_trusted;
                self.note(|| format!("the user trusts the folder: {is_trusted}"));
                let setup = self.setup();
                if let Some(host) = &mut self.host {
                    host.session.set_setup(setup);
                }
            }
            Happening::Break => {
                let minutes = self.rng.pick(&[50, 61, 300]);
                self.slept += minutes * 60_000;
                self.note(|| format!("nothing happens for {minutes} minutes"));
            }
            Happening::CalmsDown => {
                self.note(|| "it calms down".into());
                self.calm = true;
                self.model.calm = true;
                if self.model.kinds.slow == Some(Slow::Tasks) {
                    // Now it can wait for them in peace.
                    for _ in 0..3 {
                        self.wish(3_000_000, WishKind::Prompt(Delivery::Queue));
                    }
                }
                // The real limit of the server stays, but nothing is close to it any more.
                self.call_nurse();
                for _ in 0..self.rng.below(4) {
                    let time = self.rng.below(6 * 3_600_000);
                    self.schedule(time, Happening::ComesBack);
                }
            }
            Happening::Nurse => self.nurse(),
            Happening::ComesBack => {
                self.note(|| "the user comes back".into());
                self.wish(1_000, WishKind::Prompt(Delivery::Queue));
                self.call_nurse();
            }
            Happening::Restarts => {
                self.kill_host();
                self.call_nurse();
            }
        }
    }

    // The host.

    fn start_host(&mut self) {
        assert!(self.host.is_none());
        self.life += 1;
        let life = self.life;
        self.note(|| format!("host {life} starts"));
        let seed = self.rng.next();
        if self.life > 1 && self.was_unfinished {
            assert!(
                self.disk.may_be_unfinished(),
                "nobody would open the session"
            );
        }
        self.model.rejected = None;
        let (setup, now) = (self.setup(), self.wall_clock());
        let alive = std::mem::take(&mut self.alive);
        let count = alive.len();
        self.checks.counts.moved += count;
        let (session, output) = self.disk.open(&self.first_model, setup, seed, now, alive);
        assert!(output.actions.is_empty(), "it starts on hold");
        let has_all = |state: &Value| {
            let before = state["carried"]["background"].as_array();
            before.map_or(0, Vec::len) == count
        };
        if let Some(state) = self.last_state.take().filter(has_all)
            && self.looks_inside
        {
            let found = session.agent().saved_state();
            assert_eq!(found, state, "it came back as something else");
        }
        let mut session = session;
        session.consults(self.rng.percent(50));
        session.keeps_cache(self.rng.percent(80));
        self.host = Some(Host {
            session,
            held: true,
            not_before: None,
            aborted: HashSet::new(),
            has_handover: false,
        });
        self.look_at_log();
        // Clients connect again and get everything from the disk, including what was just saved.
        self.reload_clients();
        if self.is_unlucky(5) {
            return self.kill_host();
        }
        self.take_back();
        if self.host.is_none() || self.release().is_none() {
            return;
        }
        if self.rng.percent(20) {
            self.plan_handover(20_000);
        }
    }

    fn plan_handover(&mut self, soon: Time) {
        let Some(host) = &mut self.host else { return };
        if !self.calm && !std::mem::replace(&mut host.has_handover, true) {
            let (life, step) = (self.life, Handover::Asked);
            let time = self.rng.below(soon);
            self.schedule(time, Happening::Handover { life, step });
        }
    }

    /// Ends what's left of a lost device, as soon as there's a host.
    fn take_back(&mut self) {
        let Some(host) = &self.host else { return };
        let grants = host.session.agent().grants();
        if let Some(lost) = self.checks.lost.filter(|lost| grants.contains(lost)) {
            self.checks.counts.taken_back += 1;
            self.deliver(Input::TakeBack(vec![lost]));
            if let Some(host) = &self.host {
                let grants = host.session.agent().grants();
                assert!(!grants.contains(&lost), "something goes on for it");
            }
        }
    }

    fn release(&mut self) -> Option<Result<Taken, Refusal>> {
        self.host.as_mut()?.held = false;
        self.deliver(Input::Release)
    }

    fn reload_clients(&mut self) {
        let Some(host) = &self.host else { return };
        let agent = host.session.agent();
        let waiting = agent.waiting().iter();
        self.client.waiting = waiting
            .filter(|prompt| !prompt.delivery.is_note())
            .cloned()
            .collect();
        self.client.background = agent.background().to_vec();
        let log = self.disk.log(0);
        assert_eq!(self.disk.times_kept(), times_kept(&log));
        let mut turns: Vec<PromptId> = Vec::new();
        for entry in log {
            if let Record::TurnStarted { turn, .. } = entry.record {
                turns.push(turn);
            }
        }
        // They keep what they have. Only the newest one can have changed without them.
        let known = self.client.turns.len();
        let is_same = |(turn, id): (&Turn, &PromptId)| turn.head.id == *id;
        assert!(
            self.client.turns.iter().zip(&turns).all(is_same),
            "a turn is gone"
        );
        for (index, id) in turns.iter().enumerate().skip(known.saturating_sub(1)) {
            let turn = self.disk.turn(*id);
            self.client.turns.truncate(index);
            self.client.turns.push(turn);
        }
        for turn in &mut self.client.turns {
            if self.paid_later.contains(&turn.head.id) {
                turn.head.usage = self.disk.turn(turn.head.id).head.usage;
            }
        }
    }

    fn kill_host(&mut self) {
        // Also what's on its way to the next one.
        self.commands.clear();
        self.alive.clear();
        let Some(host) = self.host.take() else { return };
        self.note(|| "the host dies".into());
        self.checks.counts.crashes += 1;
        self.end_host(host);
        let time = 50 + self.rng.below(5_000);
        self.schedule(time, Happening::HostStarts);
    }

    fn end_host(&mut self, host: Host<D::Session>) {
        let agent = host.session.agent();
        // Whatever a host knew must be in the log, except for what it was doing right then.
        self.last_state = (!is_in_a_call(agent)).then(|| agent.saved_state());
        self.was_unfinished = agent.is_unfinished();
        drop(host);
        self.disk.host_died();
        self.checks.host_died();
    }

    fn is_unlucky(&mut self, percent: u64) -> bool {
        !self.calm && self.rng.percent(percent)
    }

    /// `None` if the host died before anyone got the answer.
    fn deliver(&mut self, input: Input) -> Option<Result<Taken, Refusal>> {
        self.deliver_for(None, input)
    }

    fn deliver_for(&mut self, by: Option<GrantId>, input: Input) -> Option<Result<Taken, Refusal>> {
        if self.is_unlucky(self.deaths) {
            self.note(|| format!("dies before it saves {}", brief(&input)));
            self.kill_host();
            return None;
        }
        let now = self.wall_clock();
        let host = self.host.as_mut()?;
        let name = self.trace.is_some().then(|| brief(&input));
        let agent = host.session.agent();
        let was_done = agent.is_done();
        let is_wish = match &input {
            Input::Prompt(_) | Input::StartPrompt(_) | Input::Resume { .. } => true,
            // Nobody has waited for this one any more, but it's news.
            Input::BackgroundEnded { call, .. } => {
                let mut all = agent.background().iter();
                all.any(|it| it.call == *call && it.is_silent)
            }
            _ => false,
        };
        if is_wish || matches!(input, Input::UseModel(_)) {
            self.model.rejected = None;
        }
        let halts = match &input {
            Input::Halt { work, .. } => Some((*work, true)),
            Input::Lift { work } => Some((*work, false)),
            _ => None,
        };
        // Its answer may have got lost. Whose work it is can have changed by then.
        let comes_twice = match &input {
            Input::Prompt(prompt) => agent.waiting().iter().any(|it| {
                let work = it.work;
                let same = Prompt {
                    by,
                    work,
                    ..prompt.clone()
                };
                *it == same
            }),
            _ => false,
        };
        let failed = match &input {
            Input::ReplyFailed { request, .. } => Some(*request),
            _ => None,
        };
        let output = host.session.handle(by, now, input);
        if output.answer == Ok(Taken::Done)
            && let Some((_, rejected)) = self.model.rejects.take_if(|(id, _)| Some(*id) == failed)
        {
            self.model.rejected = Some(rejected);
        }
        let is_fine = !comes_twice || output.answer == Ok(Taken::Already);
        assert!(is_fine, "it has only come twice");
        if let Some((work, halts)) = halts.filter(|_| output.answer == Ok(Taken::Done)) {
            self.checks.halts(work, halts);
        }
        let agent = host.session.agent();
        let still_is = agent.turn().is_none() || !was_done || is_wish;
        assert!(still_is, "it wasn't done");
        if let Some(name) = name {
            let answer = &output.answer;
            let actions: Vec<_> = output.actions.iter().map(brief_action).collect();
            let text = format!("{name} -> {answer:?} {actions:?}");
            self.note(|| text);
        }
        self.look_at_log();
        if self.is_unlucky(self.deaths) {
            self.note(|| "dies right after saving that".into());
            self.kill_host();
            return None;
        }
        Some(self.carry_out(output))
    }

    fn look_at_log(&mut self) {
        let entries = self.disk.log(self.seen);
        self.seen += entries.len();
        for entry in &entries {
            match &entry.record {
                Record::Replied { reply, .. } => self.model.reply_arrived(reply),
                Record::ModelChosen(choice) => self.model.chosen.clone_from(&choice.model),
                Record::StretchStarted(_) => self.model.stretch_began(),
                _ => {}
            }
        }
        self.checks.saved(&entries, self.real_time());
    }

    fn carry_out(&mut self, output: Output) -> Result<Taken, Refusal> {
        for event in &output.events {
            self.client.hear(event);
            self.after(event);
        }
        for action in output.actions {
            self.act(action);
        }
        if let Some(host) = &self.host {
            let agent = host.session.agent();
            let waiting = agent.waiting().iter();
            let waiting = waiting.filter(|prompt| !prompt.delivery.is_note());
            // Clients don't see who has sent it, or whose work it is.
            let shown = |prompt: &Prompt| Prompt {
                work: None,
                from_agent: false,
                by: None,
                ended: None,
                silent: None,
                missing: None,
                ..prompt.clone()
            };
            assert!(
                waiting.map(shown).eq(self.client.waiting.iter().map(shown)),
                "clients see another queue"
            );
            // They don't see whose work it is, and that can change without anything else.
            let shown = |all: &[InBackground]| {
                let all = all.iter().cloned();
                let all = all.map(|it| InBackground { work: None, ..it });
                all.collect::<Vec<_>>()
            };
            let seen = shown(&self.client.background);
            assert_eq!(
                shown(agent.background()),
                seen,
                "clients see something else"
            );
            let works = &self.checks.works;
            let is_free = agent.turn().is_none() && !agent.is_on_hold();
            let mut waiting = self.client.waiting.iter();
            assert!(
                !is_free || waiting.all(|prompt| works.is_broken_off(works.of_prompt(prompt))),
                "a prompt has to wait for nothing"
            );
            self.checks.makes_way();
            self.checks.waits(agent);
        }
        output.answer
    }

    fn after(&mut self, event: &Event) {
        let (clock, now) = (self.wall_clock(), self.real_time());
        match event {
            Event::Retrying { at, .. } => {
                let wait = at.since(clock).as_millis() as u64;
                assert!(wait > 0);
                if let Some(host) = &mut self.host {
                    host.not_before = Some(now + wait);
                }
            }
            Event::ModelChosen(_) | Event::TurnResumed { .. } => {
                if let Some(host) = &mut self.host {
                    host.not_before = None;
                }
            }
            Event::TurnEnded { turn, end, .. } => {
                assert!(
                    *end != TurnEnd::Refused || !self.model.refuses_again,
                    "it still gets what it has refused before"
                );
                let is_about_way = match end {
                    TurnEnd::Failed(failure) => failure.kind == FailureKind::Rejected,
                    _ => *end == TurnEnd::Refused,
                };
                assert!(
                    !is_about_way || !self.model.minds_way,
                    "it ends because of a reply that has made way"
                );
                assert!(
                    !is_about_way || !self.model.minds_file,
                    "it ends because of a file, and nobody hears why"
                );
                self.model.rejected = None;
                // Whoever starts something new may try at once. Steering isn't new.
                if *end != TurnEnd::Steered
                    && let Some(host) = &mut self.host
                {
                    host.not_before = None;
                }
                if let Some(late) = what_has_changed(*turn).filter(|_| knows_it_late(*turn)) {
                    let late = Changed {
                        is_late: true,
                        ..late
                    };
                    let time = self.rng.below(20_000);
                    self.report(time, self.life, Input::Changed(late.into()));
                }
                let seen = self.client.turns.last().unwrap().clone();
                assert_eq!(seen.head.id, *turn);
                if self.rng.percent(20) {
                    self.compare(&seen);
                }
            }
            Event::CallChanged { call, .. } => {
                if let CallState::NeedsApproval { .. } = call.state {
                    self.answer_question(call.id);
                }
            }
            Event::BackgroundChanged => {
                let agent = self.host.as_ref().map(|host| host.session.agent());
                self.client.background = agent.unwrap().background().to_vec();
                if self.rng.percent(20) {
                    self.plan_handover(3_000);
                }
            }
            _ => {}
        }
    }

    fn act(&mut self, action: Action) {
        let (life, now) = (self.life, self.real_time());
        let Some(host) = &mut self.host else { return };
        let starts_something = matches!(
            action,
            Action::Ask { .. }
                | Action::Check(_)
                | Action::Run(_)
                | Action::Consult { .. }
                | Action::Refresh { .. }
        );
        assert!(
            !host.held || !starts_something,
            "it starts something on hold"
        );
        match action {
            Action::Ask { id, request } => {
                if let Some(time) = host.not_before.take()
                    && !self.clock_was_set
                {
                    assert!(now >= time, "it doesn't wait long enough");
                }
                let size = (self.model.tokens(&request), self.model.bytes(&request));
                self.checks.request(id, &request, now, size);
                let is_told = request.history.len() == 1 && fakes::is_summary(&request);
                if is_told && self.model.kinds.are_known {
                    self.checks.counts.told += 1;
                }
                let is_same = |rejected: String| rejected == fakes::whole(&request);
                let is_repeated = self.model.rejected.take().is_some_and(is_same);
                assert!(!is_repeated, "it sends again what was rejected");
                let stream = self.model.answer(&request, host.session.agent().model());
                let failure = stream.failure.as_ref().map(|(_, error)| error.kind);
                if failure == Some(ModelErrorKind::Rejected) {
                    self.model.rejects = Some((id, fakes::whole(&request)));
                }
                let mut time = self.rng.below(200);
                let mut borders = stream.borders.into_iter().peekable();
                let mut way = Way {
                    borders: Vec::new(),
                    changes: 0,
                };
                for (number, (after, event)) in stream.pieces.into_iter().enumerate() {
                    time += after;
                    while let Some((_, reply)) = borders.next_if(|(count, _)| *count == number + 1)
                    {
                        way.borders.push((self.now + time, reply));
                    }
                    let request = id;
                    let is_text = matches!(event, ReplyEvent::Text(_));
                    let input = Input::Reply { request, event };
                    self.report(time, life, input);
                    if is_text && self.rng.percent(10) {
                        let input = Input::Picture {
                            request,
                            address: "a.png".into(),
                            picture: fakes::picture(),
                        };
                        self.report(time, life, input);
                    }
                }
                self.ways.insert(id, way);
                if let Some((after, error)) = stream.failure {
                    let request = id;
                    let input = Input::ReplyFailed { request, error };
                    self.report(time + after, life, input);
                }
                // If it takes long, the user loses their patience.
                if time > 2_000 && !self.calm {
                    self.wish(time, WishKind::Prompt(Delivery::Steer));
                }
            }
            Action::MakeWay { id, is_wanted } => {
                self.checks.tells_reply(id, is_wanted);
                let way = self.ways.get_mut(&id).expect("nobody writes that");
                // Sometimes, it's too late to change one's mind.
                way.changes += u32::from(is_wanted || self.rng.percent(50));
                let changes = way.changes;
                let mut times = way.borders.iter().map(|(time, _)| *time);
                if is_wanted && let Some(time) = times.find(|time| *time >= self.now) {
                    // It may still finish more than that.
                    let time = time - self.now + self.rng.below(100);
                    let request = id;
                    let happening = Happening::MakesWay {
                        life,
                        request,
                        changes,
                    };
                    self.schedule(time, happening);
                }
                if is_wanted && self.is_unlucky(50) {
                    self.regret();
                }
            }
            Action::Refresh { id, request, until } => {
                self.checks.keeps(id, &request, now);
                let left = until.since(self.wall_clock());
                let least = if request.short_cache { 10 } else { 60 };
                assert!(left >= Duration::from_secs(least), "only {left:?} left");
                let result = self.model.keep(&request);
                let longest = self.rng.pick(&[100, 10_000]);
                let time = self.rng.below(longest);
                let input = Input::Refreshed {
                    request: id,
                    result,
                };
                self.report(time, life, input);
                if self.calm && self.rng.percent(10) {
                    self.schedule(time / 2, Happening::Restarts);
                }
            }
            // The rest of the stream still arrives now and then. Nobody may care.
            Action::Abort { id } => {
                host.aborted.insert(id);
                self.ways.remove(&id);
                self.checks.drops_reply(id);
                if self.rng.percent(50) {
                    self.cancel(id);
                }
            }
            Action::Consult { id, moment } => {
                self.checks.consults(&moment);
                let count = match self.calm {
                    true => 0,
                    false => self.rng.pick(&[0, 0, 0, 1, 2]),
                };
                let number = self.count;
                let notes = (0..count).map(|note| {
                    let message = UserMessage {
                        author: Author::Sepulkit,
                        parts: vec![Part::Text(format!("Advice {number}.{note}"))],
                    };
                    (NoteReason::Advice, message)
                });
                let input = Input::Advised {
                    request: id,
                    notes: notes.collect(),
                };
                let longest = self.rng.pick(&[1, 50, 10_000]);
                let time = self.rng.below(longest);
                self.report(time, life, input);
            }
            Action::Check(work) => {
                self.checks.wants_check(&work);
                let (call, check) = (work.call, fakes::check(&work));
                let input = Input::Checked { call, check };
                let time = self.rng.below(5);
                self.report(time, life, input);
            }
            Action::Run(work) => {
                self.checks.runs(&work);
                let call = work.call;
                if let Some((time, kind)) = fakes::lets_go_after(&work) {
                    self.schedule(time, Happening::LetsGo { call, kind });
                }
                let (time, is_partial) = (fakes::time_of(&work), false);
                self.schedule(time, Happening::Over { call, is_partial });
                if self.rng.percent(10) {
                    let usage = Usage {
                        input: 1 + self.rng.below(100),
                        ..Usage::default()
                    };
                    let input = Input::Spent {
                        call: Some(call),
                        model: "another".into(),
                        usage,
                    };
                    let time = self.rng.below(20_000);
                    self.report(time, life, input);
                }
                let command = Command {
                    work,
                    is_in_background: false,
                    is_over: false,
                };
                self.commands.insert(call, command);
            }
            Action::Cancel { call } => {
                self.checks.cancels(call);
                if !fakes::flag(&self.commands[&call].work, "stubborn") {
                    self.stop_soon(call);
                }
            }
            Action::Detach { call } => {
                self.checks.detaches(call);
                if fakes::flag(&self.commands[&call].work, "lets_go") {
                    let kind = Background::Task;
                    let time = self.rng.below(1_000);
                    self.schedule(time, Happening::LetsGo { call, kind });
                }
            }
            // That's up to the next host by now.
            Action::EndBackground { call } if self.alive.contains(&call) => {}
            Action::EndBackground { call } => {
                self.checks.ends_background(call);
                assert!(self.commands.contains_key(&call), "it isn't there any more");
                self.stop_soon(call);
            }
            Action::Wake { at } => {
                self.forget(|input| matches!(input, Input::Wake));
                if let Some(at) = at {
                    let time = at.since(self.wall_clock()).as_millis() as u64;
                    self.report(time, life, Input::Wake);
                }
            }
        }
    }

    /// A command has asked a model something. If its turn is over by then, clients only see that in the turn
    /// when they read it again. Another one may start right then.
    fn has_spent(&mut self, call: Option<ExecutionId>, usage: Usage, input: Input) {
        let agent = self.host.as_ref().unwrap().session.agent();
        let last = self.client.turns.last().map(|turn| turn.head.id);
        let over = agent.earlier_turn_of(call);
        let over = over.or(last.filter(|_| agent.turn().is_none()));
        self.pay_later(over, usage, input);
    }

    /// The turn that pays for this may be `over`.
    fn pay_later(&mut self, over: Option<PromptId>, usage: Usage, input: Input) {
        self.paid_later.extend(over);
        if self.deliver(input).is_none() {
            return;
        }
        // Clients don't hear any more what such a turn has used.
        let mut turns = self.client.turns.iter_mut();
        if let Some(turn) = turns.find(|turn| Some(turn.head.id) == over) {
            turn.head.usage += usage;
        }
    }

    /// Nothing more comes of this request.
    fn cancel(&mut self, id: RequestId) {
        self.forget(|input| match input {
            Input::Reply { request, .. }
            | Input::Picture { request, .. }
            | Input::ReplyFailed { request, .. }
            | Input::Refreshed { request, .. }
            | Input::Advised { request, .. } => *request == id,
            _ => false,
        });
    }

    /// The host won't tell its agent any of these.
    fn forget(&mut self, is_it: impl Fn(&Input) -> bool) {
        self.happenings.retain(|_, happening| match happening {
            Happening::Report { input, .. } => !is_it(input),
            _ => true,
        });
        let left: HashSet<u64> = self.happenings.keys().copied().collect();
        self.future
            .retain(|Reverse((_, number))| left.contains(number));
    }

    fn make_way(&mut self, id: RequestId, changes: u32) {
        let is_end = |happening: &Happening| match happening {
            Happening::Report { input, .. } => match &**input {
                Input::Reply { request, event } => {
                    *request == id && matches!(event, ReplyEvent::Finished(_))
                }
                _ => false,
            },
            _ => false,
        };
        let is_there = self.happenings.values().any(is_end);
        let way = self.ways.get(&id).filter(|way| way.changes == changes);
        let Some(way) = way.filter(|_| is_there) else {
            return;
        };
        let finished = way.borders.iter().rev().find(|(time, _)| *time <= self.now);
        let reply = Box::new(finished.unwrap().1.clone());
        self.cancel(id);
        self.ways.remove(&id);
        let event = ReplyEvent::Finished(reply);
        self.deliver(Input::Reply { request: id, event });
        // Before there's an answer, something else comes to the user's mind.
        if !self.calm {
            self.wish(300, WishKind::Prompt(Delivery::Steer));
        }
    }

    fn stop_soon(&mut self, call: ExecutionId) {
        let time = self.rng.below(500);
        let is_partial = true;
        self.schedule(time, Happening::Over { call, is_partial });
    }

    fn is_over(&mut self, call: ExecutionId, is_partial: bool) {
        // It may have died with its host.
        let Some(command) = self.commands.get_mut(&call) else {
            return;
        };
        if self.host.is_none() {
            // The next one sees that at once.
            return self.schedule(20, Happening::Over { call, is_partial });
        }
        let is_known = std::mem::replace(&mut command.is_over, true);
        let work = &command.work;
        let input = match command.is_in_background {
            true => Input::BackgroundEnded {
                call,
                outcome: fakes::end(work, is_partial),
            },
            false => Input::Ran {
                call,
                outcome: fakes::outcome(work, is_partial),
            },
        };
        // Sometimes it's reported twice. Nobody may care.
        if !is_known || self.rng.percent(10) {
            self.deliver(input);
        }
    }

    fn let_go(&mut self, call: ExecutionId, kind: Background) {
        let Some(command) = self.commands.get_mut(&call) else {
            return;
        };
        if self.host.is_none() || command.is_over || command.is_in_background {
            return;
        }
        command.is_in_background = true;
        let outcome = fakes::let_go(&command.work, kind);
        self.deliver(Input::Ran { call, outcome });
        if self.rng.percent(40) {
            let time = self.rng.below(20_000);
            self.schedule(time, Happening::IsSilent(call));
        }
    }

    fn is_silent(&mut self, call: ExecutionId) {
        let command = self.commands.get(&call).filter(|it| !it.is_over);
        if command.is_none() || self.host.is_none() {
            return;
        }
        let parts = vec![Part::Text(format!("silence-of-{call}"))];
        self.deliver(Input::BackgroundSilent { call, parts });
        // The next host doesn't know that the agent has heard this.
        if self.rng.percent(30) {
            let time = self.rng.below(20_000);
            self.schedule(time, Happening::IsSilent(call));
        }
    }

    fn hand_over(&mut self, step: Handover) {
        let life = self.life;
        let since = match step {
            Handover::Asked => {
                self.note(|| "a handover is wanted".into());
                let answer = self.deliver(Input::Hold);
                let (Some(_), Some(host)) = (answer, &mut self.host) else {
                    return;
                };
                host.held = true;
                let since = self.now;
                if self.rng.percent(70) && self.deliver(Input::Detach).is_none() {
                    return;
                }
                since
            }
            Handover::Waiting { since } => since,
        };
        let Some(host) = &self.host else { return };
        if host.session.agent().is_at_rest() {
            if self.rng.percent(25) {
                self.note(|| "the handover is called off".into());
                self.release();
                return;
            }
            self.checks.counts.handovers += 1;
            self.version += 1;
            self.tools += self.rng.below(2);
            let background = host.session.agent().background().iter();
            let mut moving: Vec<ExecutionId> = background.map(|it| it.call).collect();
            // Now and then, one of them can't come along.
            moving.retain(|_| self.rng.percent(90));
            for call in moving {
                if !self.move_over(call) {
                    return;
                }
            }
            if let Some(host) = self.host.take() {
                assert!(
                    host.session.agent().is_at_rest(),
                    "nobody can wait for that"
                );
                self.end_host(host);
            }
            self.commands.retain(|call, _| self.alive.contains(call));
            return self.schedule(20, Happening::HostStarts);
        }
        if self.now > since + 1_500 && self.deliver(Input::Interrupt).is_none() {
            return;
        }
        let step = Handover::Waiting { since };
        self.schedule(100, Happening::Handover { life, step });
    }

    /// Gives this to the next host. Returns whether this one is still there.
    fn move_over(&mut self, call: ExecutionId) -> bool {
        self.alive.push(call);
        // Somebody may want to stop it before the agent knows, or after that.
        for is_late in [false, true] {
            let why = Stopped::ByUser;
            if self.rng.percent(10) && self.deliver(Input::StopBackground { call, why }).is_none() {
                return false;
            }
            if !is_late && self.deliver(Input::BackgroundMoved { call }).is_none() {
                return false;
            }
        }
        true
    }

    // The clients.

    fn answer_question(&mut self, call: ExecutionId) {
        if self.rng.percent(15) {
            // Somebody writes something new instead.
            return self.wish(3_000, WishKind::Prompt(Delivery::Steer));
        }
        let decision = match self.rng.below(10) {
            0..3 => Decision::Deny {
                message: self.rng.percent(50).then(|| format!("Don't do {call}.")),
            },
            _ => Decision::Approve,
        };
        if decision == Decision::Approve {
            self.checks.approved_by_clients.insert(call);
        }
        let input = Input::Decide { call, decision };
        let by = self.somebody();
        self.wishes.push(Wish {
            kind: WishKind::SendAgain,
            input: Some(input),
            is_answered: false,
            by,
        });
        let time = self.rng.below(3_000);
        self.schedule(time, Happening::Wish(self.wishes.len() - 1));
    }

    /// The user takes back what they've just said.
    fn regret(&mut self) {
        let mut waiting = self.client.waiting.iter().rev();
        let Some(prompt) = waiting.find(|prompt| prompt.delivery == Delivery::Steer) else {
            return;
        };
        let input = Some(Input::RemovePrompt(prompt.id));
        self.wish(1_000, WishKind::RemovePrompt);
        self.wishes.last_mut().unwrap().input = input;
    }

    fn grant(&mut self, number: usize) {
        if self.host.is_none() {
            return self.schedule(200, Happening::Wish(number));
        }
        let by = self.wishes[number].by;
        if by.is_some() && by == self.checks.lost {
            self.wishes[number].is_answered = true;
            return;
        }
        if self.wishes[number].input.is_none() {
            match self.decide(self.wishes[number].kind, number) {
                Some(input) => self.wishes[number].input = Some(input),
                None => {
                    self.wishes[number].is_answered = true;
                    return;
                }
            }
        }
        let input = self.wishes[number].input.clone().unwrap();
        let prompt = match &input {
            Input::Prompt(prompt) => Some(prompt.id),
            Input::RemovePrompt(prompt) => {
                self.checks.removed_by_clients.insert(*prompt);
                None
            }
            // The host sees that the session is there already.
            Input::Moved { to, .. } if self.checks.has_moved(to) => {
                self.wishes[number].is_answered = true;
                return;
            }
            _ => None,
        };
        let answer = self.deliver_for(by, input);
        // On its way back, an answer can get lost, too.
        let arrives = !self.is_unlucky(15);
        if let (Some(answer), true) = (answer, arrives) {
            self.wishes[number].is_answered = true;
            if let (Some(prompt), Ok(_)) = (prompt, answer) {
                self.checks.acknowledged.insert(prompt);
            }
            // Sometimes it's sent once more for no reason.
            if !self.is_unlucky(10) {
                return;
            }
        }
        let time = 100 + self.rng.below(2_000);
        self.schedule(time, Happening::Wish(number));
    }

    /// What a user would do who sees what the client shows.
    fn decide(&mut self, kind: WishKind, number: usize) -> Option<Input> {
        let waiting = &self.client.waiting;
        let pick = |rng: &mut Rng| {
            let index = rng.below(waiting.len() as u64) as usize;
            waiting.get(index).cloned()
        };
        Some(match kind {
            WishKind::Prompt(delivery) => {
                let id = PromptId(Uuid::from_u128(0xaaaa_0000 + number as u128));
                // Something else begins with it, or another agent has something to say about that.
                let known = self.client.turns.iter().rev();
                let known = known.filter_map(|turn| turn.head.work).next();
                let elsewhere = 0xbbbb_0000 + u128::from(self.rng.below(3));
                let elsewhere = PromptId(Uuid::from_u128(elsewhere));
                // An agent doesn't remember what has become of more than 20. So at some point, only the user says
                // something.
                let is_room = self.checks.works.others().count() < 12;
                let (work, from_agent) = match self.rng.below(20) {
                    _ if delivery == Delivery::Note || !is_room => (None, false),
                    0..8 => (Some(id), false),
                    8..11 => (known, true),
                    // An automation goes on with what has failed.
                    11..13 => (self.checks.works.newest_broken_off(), false),
                    // An agent of another session wants something here for an automation that isn't.
                    13..15 => (Some(elsewhere), true),
                    _ => (None, self.is_delegated || self.rng.percent(30)),
                };
                let goes_on = work.is_some_and(|work| work != id) && !from_agent;
                let delivery = match goes_on {
                    true => Delivery::Wake,
                    false => delivery,
                };
                Input::Prompt(Prompt {
                    id,
                    message: UserMessage {
                        author: match delivery {
                            Delivery::Note | Delivery::Wake => Author::Sepulkit,
                            _ => Author::User,
                        },
                        parts: {
                            // Some people have more to say.
                            let more = " Or else.".repeat([0, 0, 30, 0, 60][number % 5]);
                            let text = format!("Prompt {number}, please.{more}");
                            let mut parts = vec![Part::Text(text)];
                            // For known models, that's too much.
                            if !self.model.kinds.are_known && self.rng.percent(10) {
                                parts.push(fakes::some_file(&mut self.rng));
                            }
                            parts
                        },
                    },
                    delivery,
                    model: match self.rng.percent(10) {
                        true => Some(self.model.kinds.choose(&mut self.rng)),
                        false => None,
                    },
                    extra: json!({ "number": number }),
                    work,
                    from_agent,
                    by: None,
                    ended: None,
                    silent: None,
                    // Its folder is gone, for example.
                    missing: self.rng.percent(5).then(|| "It isn't there.".into()),
                })
            }
            WishKind::ChangePrompt => {
                let mut prompt = pick(&mut self.rng)?;
                prompt.message.parts = vec![Part::Text(format!("Prompt changed by {number}."))];
                match self.rng.below(10) {
                    0..5 => prompt.delivery = Delivery::Steer,
                    5 => {
                        prompt.message.author = Author::Sepulkit;
                        prompt.delivery = Delivery::Note;
                    }
                    _ => {}
                }
                Input::Prompt(prompt)
            }
            WishKind::RemovePrompt => Input::RemovePrompt(pick(&mut self.rng)?.id),
            WishKind::OrderPrompts => {
                let mut order: Vec<PromptId> = waiting.iter().map(|prompt| prompt.id).collect();
                order.reverse();
                order.truncate(2);
                Input::OrderPrompts(order)
            }
            WishKind::Stop => {
                let turn = self.client.turns.last()?;
                Input::Stop { turn: turn.head.id }
            }
            WishKind::Halt => {
                // Maybe it's one that has only left something.
                let works = self
                    .client
                    .turns
                    .iter()
                    .rev()
                    .filter_map(|turn| turn.head.work);
                let works: Vec<PromptId> = works.take(2).collect();
                let work = *works.get(self.rng.below(works.len() as u64) as usize)?;
                let message = "It has cost enough.".into();
                match self.rng.below(4) {
                    0 => Input::Lift { work },
                    _ => Input::Halt { work, message },
                }
            }
            WishKind::Resume => {
                let turn = self.client.turns.last()?;
                Input::Resume { turn: turn.head.id }
            }
            WishKind::Model => Input::UseModel(self.model.kinds.choose(&mut self.rng)),
            WishKind::Move => Input::Moved {
                from: "/old".into(),
                to: format!("/new-{number}").into(),
            },
            WishKind::StopBackground => {
                let all = &self.client.background;
                let index = self.rng.below(all.len() as u64) as usize;
                let call = all.get(index)?.call;
                let why = self.rng.pick(&[
                    Stopped::ByUser,
                    Stopped::ByUser,
                    Stopped::ByAgent,
                    Stopped::Forgotten,
                    Stopped::Archived,
                ]);
                if why == Stopped::ByAgent {
                    self.checks.stopped_by_agent.insert(call);
                }
                Input::StopBackground { call, why }
            }
            WishKind::Start => Input::StartPrompt(waiting.first()?.id),
            WishKind::SendAgain => Input::Prompt(waiting.first()?.clone()),
        })
    }

    fn call_nurse(&mut self) {
        if !std::mem::replace(&mut self.is_nursed, true) {
            self.schedule(0, Happening::Nurse);
        }
    }

    fn nurse(&mut self) {
        let Some(host) = &self.host else {
            return self.schedule(500, Happening::Nurse);
        };
        let agent = host.session.agent();
        let is_held = host.held;
        let question = agent.questions().first().map(|call| call.id);
        let status = agent.status();
        let is_open = self.wishes.iter().any(|wish| !wish.is_answered);
        let left = agent.background().first().map(|it| it.call);
        let is_unfinished = agent.is_unfinished();
        if is_held {
            // A handover may be going on. It comes to its end by itself.
        } else if let Some(call) = question {
            self.checks.approved_by_clients.insert(call);
            let decision = Decision::Approve;
            self.deliver(Input::Decide { call, decision });
        } else if status == Status::Failed {
            let turn = self.client.turns.last().unwrap().head.id;
            self.deliver(Input::Resume { turn });
        } else if status == Status::Idle
            && let Some(prompt) = self.client.waiting.first()
        {
            let prompt = prompt.id;
            self.deliver(Input::StartPrompt(prompt));
        } else if status == Status::Idle
            && let Some(call) = left
        {
            // Most of it ends by itself, and some of it takes its time.
            let is_slow = self.model.kinds.slow == Some(Slow::Tasks);
            if self.rng.below(if is_slow { 2_000 } else { 100 }) == 0 {
                let why = Stopped::ByUser;
                self.deliver(Input::StopBackground { call, why });
            }
        } else if status == Status::Idle && !is_unfinished && !is_open {
            self.is_nursed = false;
            return;
        }
        self.schedule(500, Happening::Nurse);
    }
}

fn is_in_a_call(agent: &Agent) -> bool {
    agent.saved_state()["calls"].to_string().contains("Started")
}

fn brief(input: &Input) -> String {
    let mut text = format!("{input:?}");
    if text.len() > 160 {
        text.truncate(text.floor_char_boundary(160));
    }
    text
}

fn brief_action(action: &Action) -> String {
    match action {
        Action::Ask { request, .. } => format!("Ask({})", request.history.len()),
        Action::Refresh { request, .. } => format!("Refresh({})", request.history.len()),
        Action::MakeWay { is_wanted, .. } => format!("MakeWay({is_wanted})"),
        Action::Abort { .. } => "Abort".into(),
        Action::Consult { moment, .. } => format!("Consult({:?})", moment.about),
        Action::Check(work) => format!("Check({})", work.tool),
        Action::Run(work) => format!("Run({})", work.call),
        Action::Cancel { call } => format!("Cancel({call})"),
        Action::Detach { call } => format!("Detach({call})"),
        Action::EndBackground { call } => format!("EndBackground({call})"),
        Action::Wake { at } => format!("Wake({:?})", at.map(|at| at.0 as i64 - START as i64)),
    }
}
