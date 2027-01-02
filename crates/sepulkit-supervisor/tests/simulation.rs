//! Plays through changes in a pretended world where everything goes wrong that can, at any time.
//!
//! Each world depends on one number, so a failure can be repeated: `SEPULKIT_SEED=123 cargo test -p
//! sepulkit-supervisor --test simulation`. `SEPULKIT_WORLDS` says how many to try, for example `50000`, or
//! `50000..100000` for the next ones.

use std::{
    collections::{HashMap, HashSet},
    env,
    ops::Range,
    path::PathBuf,
    time::Duration,
};

use sepulkit_supervisor::{
    machine::{Action, End, Found, Input, Limits, Machine},
    message::{Heir, Order, Phase},
    state::{Known, Outcome, Process, Request, Stage, State, Version},
};
use uuid::Uuid;

const TICK: Duration = Duration::from_millis(50);

/// No test takes that long.
const END_OF_TIME: Duration = Duration::from_secs(20_000);

/// How long a film takes until it's rendered.
const FILM: Duration = Duration::from_secs(100_000);

/// What's wrong with a version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flavour {
    Good,
    /// Works, but the model never says anything, for example because there's no network.
    NeverProven,
    /// Works, but doesn't end when it's asked to.
    HatesToEnd,
    /// Passes its probation, and then crashes over and over.
    DiesLater,
    Damaged,
    CantStart,
    DiesAtOnce,
    NeverReady,
    NeverConnects,
    DiesTakingOver,
    /// Answers, but doesn't get on.
    StuckTakingOver,
    DeafTakingOver,
    FailsToTakeOver,
    DiesOnProbation,
    StuckOnProbation,
    DeafOnProbation,
    /// Works, but then its agent can't talk to the model.
    FailsOnProbation,
    BadWindow,
}

use Flavour::*;

const BAD: [Flavour; 14] = [
    Damaged,
    CantStart,
    DiesAtOnce,
    NeverReady,
    NeverConnects,
    DiesTakingOver,
    StuckTakingOver,
    DeafTakingOver,
    FailsToTakeOver,
    DiesOnProbation,
    StuckOnProbation,
    DeafOnProbation,
    FailsOnProbation,
    BadWindow,
];

const FINE: [Flavour; 4] = [Good, NeverProven, HatesToEnd, DiesLater];

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    /// True once in so many times. Never for 0.
    fn once_in(&mut self, times: u64) -> bool {
        times > 0 && self.below(times) == 0
    }

    fn time(&mut self, millis: Range<u64>) -> Duration {
        Duration::from_millis(millis.start + self.below(millis.end - millis.start))
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u64) as usize]
    }
}

/// How bad it gets. Each number means "once in so many times", and 0 means never.
#[derive(Clone, Copy, Debug, Default)]
struct Chaos {
    /// The supervisor is killed, between any two things that it does.
    supervisor: u64,
    /// All of these once in so many ticks.
    host: u64,
    /// The host of the version that counts, but not a new one.
    old_host: u64,
    power: u64,
    full_disk: u64,
    connection: u64,
    back: u64,
    end: u64,
}

struct Host {
    number: u32,
    instance: Uuid,
    version: Version,
    flavour: Flavour,
    is_new: bool,
    parent: u64,
    phase: Phase,
    /// When it gets on with starting or taking over.
    next: Duration,
    is_linked: bool,
    link_at: Duration,
    is_proven: bool,
    since: Duration,
    /// When it was last free, or got on with something.
    free: Duration,
    is_paused: bool,
    /// Can take over the commands of another host.
    takes_commands: bool,
    /// Whoever can take over the commands of this one.
    heir: Option<Heir>,
    ends: Option<Duration>,
    dies: Option<Duration>,
    is_told_to_end: bool,
}

/// An agent has started it.
struct Command {
    until: Duration,
    /// The host that looks after it. It doesn't live any longer than that one.
    owner: Uuid,
    /// The host in which it was started. On Linux, both stay in one group, wherever it goes.
    origin: Uuid,
}

struct Supervisor {
    machine: Machine,
    number: u64,
    since: Duration,
    /// What it hears, and when.
    inbox: Vec<(Duration, Input)>,
    /// What comes of the last check, and when.
    check: Option<(Duration, Version, Result<(), String>)>,
    waits_for_folder: bool,
    /// If one of these hosts ends, that's in order.
    may_end: HashSet<Uuid>,
    /// It starts the next one as soon as nothing else is going on.
    needs_successor: bool,
    /// When the next one is ready to take over.
    successor: Option<Duration>,
}

struct World {
    random: Random,
    chaos: Chaos,
    limits: Limits,
    now: Duration,
    disk: State,
    is_full: bool,
    supervisor: Option<Supervisor>,
    next_supervisor: Duration,
    supervisors: u64,
    hosts: Vec<Host>,
    /// The system is just creating these.
    coming: Vec<Host>,
    commands: Vec<Command>,
    processes: u32,
    folder: Option<u32>,
    flavours: HashMap<String, Flavour>,
    /// The versions that can take over commands.
    takers: HashSet<String>,
    /// What somebody wants, and hasn't got an answer to.
    asks: Vec<Request>,
    /// The same for windows that don't work.
    complaints: Vec<(Uuid, Version)>,
    requests: Vec<Request>,
    /// What the hosts have heard.
    heard: Vec<Outcome>,
    /// The system has a problem, and can't start anything.
    nothing_starts: bool,
    has_gone_back: bool,
    /// The disk was full when a supervisor was killed, so the next one doesn't know everything.
    has_forgotten: bool,
    is_over: bool,
    trace: Vec<String>,
}

fn version(name: &str) -> Version {
    Version::named(name)
}

impl World {
    fn new(seed: u64, chaos: Chaos) -> Self {
        let limits = Limits {
            check: Duration::from_secs(40),
            proof: Duration::from_secs(40),
            failing: Duration::from_secs(100),
            ..Limits::default()
        };
        let disk = State {
            current: Some(version("first")),
            ..State::default()
        };
        Self {
            random: Random(seed),
            chaos,
            limits,
            now: Duration::ZERO,
            disk,
            is_full: false,
            supervisor: None,
            next_supervisor: Duration::ZERO,
            supervisors: 0,
            hosts: Vec::new(),
            coming: Vec::new(),
            commands: Vec::new(),
            processes: 0,
            folder: None,
            flavours: HashMap::from([("first".to_owned(), Good)]),
            takers: HashSet::new(),
            asks: Vec::new(),
            complaints: Vec::new(),
            requests: Vec::new(),
            heard: Vec::new(),
            nothing_starts: false,
            has_gone_back: false,
            has_forgotten: false,
            is_over: false,
            trace: Vec::new(),
        }
    }

    fn say(&mut self, words: String) {
        self.trace
            .push(format!("{:8.2} {words}", self.now.as_secs_f64()));
    }

    /// Somebody wants a new version.
    fn want(&mut self, name: &str, flavour: Flavour, at_once: bool) -> Uuid {
        self.flavours.insert(name.into(), flavour);
        let id = Uuid::from_u128(u128::from(self.random.next()));
        let request = Request {
            id,
            to: version(name),
            at_once,
            is_way_back: false,
        };
        self.say(format!("somebody wants {name}, which is {flavour:?}"));
        self.asks.push(request.clone());
        self.requests.push(request);
        id
    }

    /// An agent in this host starts something.
    fn run_command(&mut self, index: usize, until: Duration) {
        let host = self.hosts[index].instance;
        self.commands.push(Command {
            until,
            owner: host,
            origin: host,
        });
    }

    /// As soon as a host works, an agent starts something that takes longer than any test.
    fn start_film(&mut self) {
        let host = loop {
            let mut hosts = self.hosts.iter();
            if let Some(index) = hosts.position(|host| works(&host.phase)) {
                break index;
            }
            self.tick();
        };
        self.run_command(host, FILM);
    }

    fn check_film(&self) {
        let mut commands = self.commands.iter();
        let film = commands.find(|command| command.until == FILM);
        let film = film.expect("the film is lost");
        assert_eq!(film.owner, self.hosts[0].instance);
    }

    fn is_busy(&self, index: usize) -> bool {
        let host = self.hosts[index].instance;
        let mut commands = self.commands.iter();
        commands.any(|command| command.owner == host && self.now < command.until)
    }

    fn state(&self) -> &State {
        match &self.supervisor {
            Some(supervisor) => supervisor.machine.state(),
            None => &self.disk,
        }
    }

    fn tick(&mut self) {
        self.now += TICK;
        let now = self.now;
        assert!(now < END_OF_TIME, "what the test waits for never happens");
        self.commands.retain(|command| now < command.until);
        self.harm();
        if self.supervisor.is_none() && !self.is_over && self.now >= self.next_supervisor {
            self.start_supervisor();
        }
        self.ask();
        let created = self.coming.extract_if(.., |host| now >= host.since);
        for host in created.collect::<Vec<_>>() {
            let number = host.number;
            let process = Process { number, started: 0 };
            let started = Input::Started(host.instance, process);
            self.hosts.push(host);
            self.tell(Duration::ZERO, started);
        }
        for index in (0..self.hosts.len()).rev() {
            self.live(index);
        }
        self.supervise();
        // Whoever drives it can ask again at any time, also if nothing has happened.
        while self.random.once_in(4) {
            self.supervise();
        }
        let serving = self.hosts.iter().filter(|host| works(&host.phase)).count();
        assert!(serving <= 1, "two hosts work at the same time");
    }

    fn harm(&mut self) {
        let chaos = self.chaos;
        if self.random.once_in(chaos.full_disk) {
            self.is_full = !self.is_full;
            self.say(format!("the disk is full: {}", self.is_full));
        }
        if self.random.once_in(chaos.host) && !self.hosts.is_empty() {
            let index = self.random.below(self.hosts.len() as u64) as usize;
            self.say(format!(
                "something kills {}",
                self.hosts[index].version.name
            ));
            self.exit(index, End::Crashed("It was killed.".into()));
        }
        if self.random.once_in(chaos.old_host) {
            let old = self.disk.current.clone();
            let mut hosts = self.hosts.iter();
            if let Some(index) = hosts.position(|host| Some(&host.version) == old.as_ref()) {
                self.say(format!(
                    "something kills {}",
                    self.hosts[index].version.name
                ));
                self.exit(index, End::Crashed("It was killed.".into()));
            }
        }
        if self.random.once_in(chaos.connection) {
            for index in 0..self.hosts.len() {
                self.unlink(index);
            }
        }
        if self.random.once_in(chaos.power) {
            self.say("the power fails".into());
            self.supervisor = None;
            self.hosts.clear();
            self.coming.clear();
            self.commands.clear();
            self.folder = None;
            self.next_supervisor = self.now + self.random.time(100..5000);
        }
        if self.random.once_in(chaos.back) && self.supervisor.is_some() {
            let id = Uuid::from_u128(u128::from(self.random.next()));
            let at_once = self.random.once_in(2);
            self.go_back(id, None, at_once);
        }
        if self.random.once_in(chaos.end)
            && let Some(supervisor) = &mut self.supervisor
        {
            supervisor.machine.handle(Input::End);
            self.say("the user ends everything".into());
        }
    }

    fn go_back(&mut self, id: Uuid, to: Option<&str>, at_once: bool) {
        let Some(supervisor) = &mut self.supervisor else {
            return;
        };
        let result = supervisor.machine.go_back(id, to, at_once);
        self.has_gone_back |= result.is_ok();
        self.say(format!("somebody goes back: {result:?}"));
    }

    fn kill_supervisor(&mut self) {
        self.say("the supervisor is killed".into());
        if self.random.once_in(2) {
            // Too early for the system to notice that somebody wants this.
            self.coming.clear();
        }
        self.lose_supervisor();
        self.next_supervisor = self.now + self.random.time(50..3000);
    }

    fn lose_supervisor(&mut self) {
        let last = self.supervisor.take().map(|it| it.machine);
        self.has_forgotten |= last.is_some_and(|last| last.saved() != Some(last.state()));
        for host in &mut self.hosts {
            host.is_linked = false;
            host.link_at = self.now + self.random.time(50..1000);
        }
    }

    /// The next one takes over in an orderly way.
    fn succeed(&mut self) {
        if let Some(supervisor) = &mut self.supervisor
            && supervisor.needs_successor
            && supervisor.machine.is_quiet()
        {
            supervisor.needs_successor = false;
            supervisor.successor = Some(self.now + self.random.time(0..5000));
        }
        let is_time = self.supervisor.as_ref().is_some_and(|supervisor| {
            let is_ready = supervisor.successor.is_some_and(|at| self.now >= at);
            let machine = &supervisor.machine;
            let is_saved = machine.saved() == Some(machine.state());
            is_ready && is_saved && machine.knows_all() && !machine.is_ending()
        });
        if is_time {
            self.say("another supervisor takes over".into());
            self.lose_supervisor();
            self.start_supervisor();
        }
    }

    fn start_supervisor(&mut self) {
        self.supervisors += 1;
        let hosts = &self.hosts;
        let lives = |process: &Process| hosts.iter().any(|host| host.number == process.number);
        let seed = u128::from(self.random.next()) << 64;
        let found = Found::OnDisk(self.disk.clone());
        let machine = Machine::new(self.limits.clone(), found, seed, lives);
        let state = machine.state();
        let known = state.active.iter().chain(&state.candidate);
        let known = known.map(|known| known.instance);
        let may_end = known.filter(|host| machine.may_end(*host)).collect();
        self.supervisor = Some(Supervisor {
            machine,
            number: self.supervisors,
            since: self.now,
            inbox: Vec::new(),
            check: None,
            waits_for_folder: false,
            may_end,
            needs_successor: false,
            successor: None,
        });
        let stage = self.disk.change.as_ref().map(|change| change.stage);
        self.say(format!("a supervisor starts, at {stage:?}"));
    }

    /// Whoever wants a version asks until it's known how it has ended.
    fn ask(&mut self) {
        let Some(supervisor) = &mut self.supervisor else {
            return;
        };
        // Whatever isn't on the disk can be forgotten.
        let Some(state) = supervisor.machine.saved() else {
            return;
        };
        let has_heard = |id: Uuid| self.heard.iter().any(|outcome| outcome.id == id);
        self.asks.retain(|request| !has_heard(request.id));
        let is_there = |version: &Version| {
            let change = state.change.as_ref();
            let change = change.filter(|change| change.stage != Stage::GoingBack);
            let new = change.map(|change| &change.request.to);
            new == Some(version) || state.current.as_ref() == Some(version)
        };
        self.complaints.retain(|(_, version)| is_there(version));
        // If a version stays all the same, its window fails once more at the next start.
        for (id, _) in &mut self.complaints {
            if state.end_of(*id).is_some() {
                *id = Uuid::from_u128(u128::from(self.random.next()));
            }
        }
        if self.now.as_millis().is_multiple_of(500) {
            for request in self.asks.clone() {
                supervisor.machine.handle(Input::Wanted(request));
            }
            for (id, version) in self.complaints.clone() {
                let problem = "It's all black.".into();
                supervisor.machine.handle(Input::WindowFailed {
                    id,
                    version,
                    problem,
                });
            }
        }
    }

    fn supervise(&mut self) {
        let now = self.now;
        let Some(supervisor) = &mut self.supervisor else {
            return;
        };
        let inbox = std::mem::take(&mut supervisor.inbox);
        for (at, input) in inbox {
            match at <= now {
                true => supervisor.machine.handle(input),
                false => supervisor.inbox.push((at, input)),
            }
        }
        if let Some((_, version, result)) = supervisor.check.take_if(|(at, ..)| *at <= now) {
            supervisor.machine.handle(Input::Checked(version, result));
        }
        if supervisor.waits_for_folder && self.folder.is_none() {
            supervisor.waits_for_folder = false;
            supervisor.machine.handle(Input::FolderIsFree);
        }
        let is_killed_on_saving = self.random.once_in(self.chaos.supervisor * 4);
        let stage = supervisor.machine.state().change.as_ref();
        let stage = stage.map(|change| change.stage);
        let (disk, is_full) = (&mut self.disk, self.is_full);
        let wall = 1_800_000_000_000 + now.as_millis() as u64;
        let time = now - supervisor.since;
        let actions = supervisor
            .machine
            .advance(time, wall, |state| match is_full {
                true => Err("The disk is full.".into()),
                false => {
                    *disk = state.clone();
                    Ok(())
                }
            });
        let change = supervisor.machine.state().change.as_ref();
        let next = change.map(|change| change.stage);
        if next != stage {
            let problem = change.and_then(|change| change.problem.clone());
            self.say(format!(
                "{stage:?} -> {next:?} {}",
                problem.unwrap_or_default()
            ));
        }
        if is_killed_on_saving {
            return self.kill_supervisor();
        }
        for action in actions {
            if self.random.once_in(self.chaos.supervisor) {
                return self.kill_supervisor();
            }
            self.act(action);
        }
        self.succeed();
    }

    /// Everything takes a moment to arrive, but nothing overtakes anything else.
    fn tell(&mut self, delay: Duration, input: Input) {
        let delay = delay + self.random.time(0..100);
        if let Some(supervisor) = &mut self.supervisor {
            let last = supervisor.inbox.last().map_or(self.now, |(at, _)| *at);
            supervisor.inbox.push((last.max(self.now + delay), input));
        }
    }

    fn act(&mut self, action: Action) {
        if !matches!(action, Action::Ping(..) | Action::Report(..)) {
            self.say(format!("{action:?}"));
        }
        let index = |world: &Self, instance: Uuid| {
            let mut hosts = world.hosts.iter();
            hosts.position(|host| host.instance == instance)
        };
        match action {
            Action::Start {
                instance,
                version,
                is_new,
            } => self.start(instance, version, is_new),
            Action::Kill(instance) => {
                if let Some(supervisor) = &mut self.supervisor {
                    supervisor.may_end.remove(&instance);
                }
                if let Some(index) = index(self, instance) {
                    self.should_end(index, true);
                    self.exit(index, End::Crashed("It was killed.".into()));
                }
                let mut coming = self.coming.extract_if(.., |host| host.instance == instance);
                if coming.next().is_some() {
                    drop(coming);
                    let end = End::Crashed("It was killed.".into());
                    self.tell(Duration::ZERO, Input::Exited(instance, end));
                }
            }
            Action::Tell {
                instance,
                order,
                heir,
            } => {
                self.check_heir(instance, &order, heir.as_ref());
                if let Some(supervisor) = &mut self.supervisor
                    && order == Order::End
                {
                    supervisor.may_end.insert(instance);
                }
                if let Some(index) = index(self, instance) {
                    self.order(index, order, heir);
                }
            }
            Action::Ping(instance, number) => {
                let Some(index) = index(self, instance) else {
                    return;
                };
                let host = &self.hosts[index];
                if host.is_linked && !host.is_deaf(self.now) {
                    let pong = Input::Pong {
                        instance,
                        number,
                        free: self.now - host.free,
                        doing: Some("dreaming".into()),
                    };
                    let delay = self.random.time(0..100);
                    self.tell(delay, pong);
                }
            }
            Action::Report(_, outcome) => {
                if !self.heard.contains(&outcome) {
                    let (name, problem) = (&outcome.to.name, &outcome.problem);
                    self.say(format!("a host hears about {name}: {problem:?}"));
                    self.heard.push(outcome);
                }
            }
            Action::Trust(_) => {
                let change = self.state().change.as_ref();
                let is_undone = change.is_some_and(|change| change.undoes.is_some());
                assert!(!is_undone, "it's about to go");
            }
            Action::TidyUp => {
                // After a change, the supervisor of another version takes over.
                if let Some(supervisor) = &mut self.supervisor {
                    supervisor.needs_successor = true;
                }
            }
            Action::Check(version) => {
                let result = match self.flavours[&version.name] {
                    Damaged => Err("It's damaged.".into()),
                    _ => Ok(()),
                };
                let at = self.now + self.random.time(100..4000);
                if let Some(supervisor) = &mut self.supervisor {
                    supervisor.check = Some((at, version, result));
                }
            }
            Action::WaitForFolder => {
                if let Some(supervisor) = &mut self.supervisor {
                    supervisor.waits_for_folder = true;
                }
            }
            Action::Exit => {
                // One that never got its turn ends by itself.
                let works = self.hosts.iter().any(|host| works(&host.phase));
                assert!(!works, "a host still works at the end");
                self.supervisor = None;
                // One day, the user starts it again.
                self.next_supervisor = self.now + self.random.time(100..9000);
            }
        }
    }

    fn start(&mut self, instance: Uuid, version: Version, is_new: bool) {
        let flavour = self.flavours[&version.name];
        if flavour == CantStart || self.nothing_starts {
            let not = Input::NotStarted(instance, "There's no such program.".into());
            return self.tell(Duration::ZERO, not);
        }
        self.processes += 1;
        let number = self.processes;
        let parent = self.supervisors;
        let takes_commands = self.takers.contains(&version.name);
        // A virus scanner can take its time.
        let now = self.now
            + match self.random.once_in(5) {
                true => self.random.time(0..9000),
                false => Duration::ZERO,
            };
        self.coming.push(Host {
            number,
            instance,
            version,
            flavour,
            is_new,
            parent,
            phase: Phase::Starting,
            next: now + self.random.time(100..2000),
            is_linked: false,
            link_at: now + self.random.time(50..800),
            is_proven: false,
            // Until it works, that's when the system creates it.
            since: now,
            free: now,
            is_paused: false,
            takes_commands,
            heir: None,
            ends: None,
            dies: None,
            is_told_to_end: false,
        });
    }

    fn unlink(&mut self, index: usize) {
        let link_at = self.now + self.random.time(50..1000);
        let host = &mut self.hosts[index];
        host.link_at = link_at;
        if host.is_linked {
            host.is_linked = false;
            let instance = host.instance;
            self.tell(Duration::ZERO, Input::Unlinked(instance));
        }
    }

    fn exit(&mut self, index: usize, end: End) {
        self.unlink(index);
        let host = self.hosts.remove(index);
        if self.folder == Some(host.number) {
            self.folder = None;
        }
        let instance = host.instance;
        self.commands.retain(|command| command.owner != instance);
        let Some(supervisor) = &self.supervisor else {
            return self.say(format!("{} is gone, and nobody sees it", host.version.name));
        };
        let end = match supervisor.number == host.parent {
            true => end,
            // Linux only tells the one that has started it.
            false if supervisor.may_end.contains(&instance) => End::Fine,
            false => End::Crashed("Nobody saw why.".into()),
        };
        if end != End::Fine {
            // Whatever it has left behind has to go, too.
            self.commands.retain(|command| command.origin != instance);
        }
        self.say(format!("{} is gone: {end:?}", host.version.name));
        self.tell(Duration::ZERO, Input::Exited(instance, end));
    }

    /// Before an old host ends, it gives its commands to the next one, if there's one that can take
    /// them. The next one still waits for its turn then.
    fn hand_over(&mut self, index: usize) {
        let host = &self.hosts[index];
        let Some(heir) = &host.heir else {
            return;
        };
        let mut hosts = self.hosts.iter();
        let Some(next) = hosts.find(|next| next.instance == heir.instance) else {
            return;
        };
        assert_eq!(next.phase, Phase::Ready);
        assert_eq!(Some(heir), next.as_heir().as_ref());
        let commands = self.commands.iter_mut();
        for command in commands.filter(|command| command.owner == host.instance) {
            command.owner = next.instance;
        }
    }

    /// An heir is the host that comes next. If there's one, the old host has to know it when it
    /// pauses or ends.
    fn check_heir(&self, instance: Uuid, order: &Order, heir: Option<&Heir>) {
        let Some(supervisor) = &self.supervisor else {
            return;
        };
        let state = supervisor.machine.state();
        let is_old = state
            .active
            .as_ref()
            .is_some_and(|it| it.instance == instance);
        let stage = state.change.as_ref().map(|change| change.stage);
        let is_time = is_old
            && matches!(stage, Some(Stage::Pausing | Stage::Leaving))
            && matches!(order, Order::Pause | Order::End)
            && !supervisor.machine.is_ending();
        let next = state.candidate.as_ref().filter(|_| is_time);
        let next = next.map(|known| known.instance);
        let mut hosts = self.hosts.iter();
        match heir {
            Some(heir) => assert_eq!(Some(heir.instance), next),
            None => {
                let next = hosts.find(|host| Some(host.instance) == next);
                assert_eq!(next.and_then(Host::as_heir), None, "nobody has named it");
            }
        }
    }

    /// Checks that nobody ends a host which works, without a reason.
    fn should_end(&mut self, index: usize, is_killed: bool) {
        let host = &self.hosts[index];
        let Some(supervisor) = &self.supervisor else {
            return;
        };
        let state = supervisor.machine.state();
        let is_broken = host.is_stuck(self.now) || host.is_deaf(self.now);
        let is_urgent = |change: &sepulkit_supervisor::state::Change| change.request.at_once;
        let has_failed = matches!(host.phase, Phase::Failed(_));
        let is_excused = supervisor.machine.is_ending()
            || state.change.as_ref().is_some_and(is_urgent)
            || self.chaos.connection > 0
            || self.has_forgotten
            || (is_killed && (is_broken || host.is_told_to_end))
            // It hands over what it can, but nobody waits for the rest.
            || (!is_killed && has_failed)
            // It didn't have to wait for them. If the next host is gone now, and so was the
            // supervisor, nobody knows whether this one is ending already.
            || host.heir.is_some();
        let can_hand_over = host.flavour == FailsOnProbation && has_failed;
        let is_working = (works(&host.phase) || can_hand_over) && self.is_busy(index);
        // One that has just begun starts its first command in a moment. If the disk is full, a new
        // supervisor doesn't know it.
        let mut known = state.active.iter().map(|known| known.instance);
        let has_begun = host.phase == Phase::TakingOver && known.any(|it| it == host.instance);
        assert!(
            is_excused || !is_working && !has_begun,
            "a host that works has to end, although commands are running"
        );
    }

    fn order(&mut self, index: usize, order: Order, heir: Option<Heir>) {
        if order == Order::End && heir.is_none() {
            self.should_end(index, false);
        }
        let (now, time) = (self.now, self.random.time(100..3000));
        let host = &mut self.hosts[index];
        if !host.is_linked || host.is_deaf(now) {
            return;
        }
        match order {
            Order::TakeOver if host.phase == Phase::Ready => {
                host.phase = Phase::TakingOver;
                host.next = now + time;
                host.free = now;
            }
            Order::TakeOver => {}
            Order::Pause => {
                host.is_paused = true;
                host.heir = heir;
            }
            Order::GoOn => {
                host.is_paused = false;
                host.heir = None;
                host.phase = Phase::Serving;
            }
            Order::End => {
                host.is_told_to_end = true;
                if host.flavour != HatesToEnd && host.ends.is_none() {
                    host.ends = Some(now + time);
                    host.heir = heir;
                }
            }
        }
        let now = Input::Now(host.instance, host.phase.clone());
        self.tell(Duration::ZERO, now);
    }

    /// Whatever a host does by itself.
    fn live(&mut self, index: usize) {
        let now = self.now;
        let (some_time, lifetime) = (self.random.time(100..3000), self.random.time(500..9000));
        let command = self.random.time(0..20_000);
        let starts_command = self.random.once_in(200) && !self.hosts[index].is_paused;
        if starts_command && works(&self.hosts[index].phase) {
            self.run_command(index, now + command);
        }
        let is_busy = self.is_busy(index);
        let host = &mut self.hosts[index];
        if host.ends.is_some_and(|ends| now >= ends) {
            self.hand_over(index);
            return self.exit(index, End::Fine);
        }
        if host.dies.is_some_and(|dies| now >= dies) {
            return self.exit(index, End::Crashed("Oh no!".into()));
        }
        // It may still have something to hand over.
        let has_failed = matches!(host.phase, Phase::Failed(_));
        let is_needed = works(&host.phase) || has_failed;
        if !is_needed && !host.is_linked {
            // Its supervisor is gone, and the next one doesn't know it.
            if now > host.link_at + Duration::from_secs(60) {
                return self.exit(index, End::Fine);
            }
        }

        if !host.is_linked
            && (host.flavour != NeverConnects || !host.is_new)
            && now >= host.link_at
            && self.supervisor.is_some()
        {
            host.is_linked = true;
            let known = Known {
                instance: host.instance,
                version: host.version.clone(),
                process: Some(Process {
                    number: host.number,
                    started: 0,
                }),
                takes_commands: host.as_heir().map(|heir| heir.pipe),
            };
            let linked = Input::Linked {
                known,
                phase: host.phase.clone(),
                is_proven: host.is_proven,
            };
            self.tell(Duration::ZERO, linked);
        }
        let host = &mut self.hosts[index];
        if is_needed && !host.is_stuck(now) {
            host.free = now;
        }
        let before = host.phase.clone();
        match host.phase {
            Phase::Starting if now >= host.next => match host.flavour {
                DiesAtOnce if host.is_new => host.dies = Some(now),
                NeverReady | NeverConnects if host.is_new => {}
                _ => host.phase = Phase::Ready,
            },
            Phase::TakingOver if now >= host.next => match (host.flavour, self.folder) {
                (_, Some(number)) if number != host.number => {
                    return self.exit(index, End::InUse);
                }
                _ if self.is_full && !host.is_new => {
                    let end = End::CantRunHere("The disk is full.".into());
                    return self.exit(index, end);
                }
                (DiesTakingOver, _) => host.dies = Some(now),
                (StuckTakingOver | DeafTakingOver, _) => self.folder = Some(host.number),
                (FailsToTakeOver, _) => host.phase = Phase::Failed("It can't.".into()),
                _ => host.serve(&mut self.folder, now),
            },
            Phase::Serving | Phase::Pausing | Phase::Paused => {
                if host.is_paused {
                    host.phase = match is_busy && host.heir.is_none() {
                        true => Phase::Pausing,
                        false => Phase::Paused,
                    };
                }
                match host.flavour {
                    DiesOnProbation => {
                        host.dies.get_or_insert(now + lifetime);
                    }
                    DiesLater => {
                        let dies = now + Duration::from_secs(11) + some_time;
                        host.dies.get_or_insert(dies);
                    }
                    _ => {}
                }
                let age = now - host.since;
                let (instance, name) = (host.instance, host.version.clone());
                if host.flavour == FailsOnProbation && host.is_new {
                    if age > some_time {
                        host.phase = Phase::Failed("Nobody understands it.".into());
                    }
                } else if matches!(host.flavour, BadWindow | FailsOnProbation)
                    && age == Duration::from_secs(3)
                {
                    // Or the user notices that it doesn't work.
                    let id = Uuid::from_u128(u128::from(self.random.next()));
                    self.complaints.push((id, name));
                } else if !matches!(host.flavour, NeverProven | BadWindow)
                    && !host.is_proven
                    && age > Duration::from_secs(2)
                {
                    host.is_proven = true;
                    self.tell(Duration::ZERO, Input::Proven(instance));
                }
            }
            _ => {}
        }
        let host = &self.hosts[index];
        if host.phase != before && host.is_linked {
            let now = Input::Now(host.instance, host.phase.clone());
            self.tell(Duration::ZERO, now);
        }
    }

    /// Runs until nothing is left to do.
    fn settle(&mut self) {
        self.chaos = Chaos::default();
        self.is_full = false;
        for _ in 0..20_000 {
            self.tick();
            if self.now.as_millis().is_multiple_of(1000) && self.is_settled() {
                return;
            }
        }
        panic!("it never gets quiet: {:?} {:#?}", self.asks, self.state());
    }

    fn is_settled(&self) -> bool {
        let state = self.state();
        let Some(supervisor) = &self.supervisor else {
            return false;
        };
        let current = state.current.as_ref();
        let flavour = self.flavours[&current.unwrap().name];
        self.asks.is_empty()
            && state.change.is_none()
            && state.waiting.is_empty()
            && supervisor.machine.host() == Some(&Phase::Serving)
            // Everything else has to go sooner or later.
            && matches!(flavour, Good | NeverProven | HatesToEnd)
            && self.hosts.len() == 1
            && self.hosts[0].is_linked
    }

    /// What whoever has wanted a version knows about it in the end.
    fn last_heard(&self, id: Uuid) -> &Outcome {
        let mut heard = self.heard.iter();
        heard.rfind(|outcome| outcome.id == id).unwrap()
    }

    /// What has to be true in the end, whatever has happened.
    fn check(&self) {
        let state = self.state();
        assert_eq!(state, &self.disk, "the last state isn't on the disk");
        let [host] = &self.hosts[..] else {
            panic!("there are {} hosts", self.hosts.len());
        };
        assert_eq!(Some(&host.version), state.current.as_ref());
        assert!(FINE.contains(&host.flavour), "a bad version has stayed");
        assert_eq!(self.folder, Some(host.number));
        assert_eq!(state.candidate, None);
        let counted = state.current.iter().chain(&state.before);
        let names: HashSet<_> = counted.map(|version| &version.name).collect();
        assert_eq!(names.len(), 1 + state.before.len(), "{state:?}");
        for request in &self.requests {
            let of_it = |outcome: &&Outcome| outcome.id == request.id;
            let ended = self.heard.iter().filter(of_it).collect::<Vec<_>>();
            // If it was fine at first, it can end once more.
            let first = ended.iter().filter(|outcome| !outcome.was_fine).count();
            assert!(
                !ended.is_empty() && first <= 1,
                "{} has ended like this: {ended:?}",
                request.to.name
            );
            let flavour = self.flavours[&request.to.name];
            if BAD.contains(&flavour) {
                let last = self.last_heard(request.id);
                assert!(last.problem.is_some(), "{flavour:?} counts as fine");
            }
        }
    }
}

impl Host {
    /// How others get to know that it can take over commands.
    fn as_heir(&self) -> Option<Heir> {
        self.takes_commands.then(|| Heir {
            instance: self.instance,
            process: Process {
                number: self.number,
                started: 0,
            },
            pipe: PathBuf::from(format!("pipe of {}", self.number)),
        })
    }

    fn serve(&mut self, folder: &mut Option<u32>, now: Duration) {
        *folder = Some(self.number);
        self.phase = Phase::Serving;
        self.since = now;
        self.free = now;
    }

    fn is_stuck(&self, now: Duration) -> bool {
        self.flavour == StuckOnProbation && now > self.since + Duration::from_secs(4)
    }

    fn is_deaf(&self, now: Duration) -> bool {
        match self.flavour {
            DeafTakingOver => self.phase == Phase::TakingOver,
            DeafOnProbation => works(&self.phase) && now > self.since + Duration::from_secs(4),
            _ => false,
        }
    }
}

fn works(phase: &Phase) -> bool {
    matches!(phase, Phase::Serving | Phase::Pausing | Phase::Paused)
}

/// Shows what has happened if a world ends badly.
fn play(seed: u64, chaos: Chaos, story: impl Fn(&mut World)) -> World {
    let mut world = World::new(seed, chaos);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| story(&mut world)));
    if let Err(problem) = result {
        let trace = &world.trace[world.trace.len().saturating_sub(120)..];
        println!(
            "{}\n\nThat was world {seed} with {chaos:?}",
            trace.join("\n")
        );
        std::panic::resume_unwind(problem);
    }
    world
}

fn worlds(count: u64) -> Range<u64> {
    let number = |text: &str| text.parse::<u64>().expect("a number");
    if let Ok(seed) = env::var("SEPULKIT_SEED") {
        return number(&seed)..number(&seed) + 1;
    }
    let Ok(wanted) = env::var("SEPULKIT_WORLDS") else {
        return 0..count;
    };
    match wanted.split_once("..") {
        Some((first, end)) => number(first)..number(end),
        None => 0..number(&wanted),
    }
}

fn wait(world: &mut World, seconds: u64) {
    let end = world.now + Duration::from_secs(seconds);
    while world.now < end {
        world.tick();
    }
}

#[test]
fn every_version_ends_as_it_deserves() {
    for flavour in BAD.into_iter().chain(FINE) {
        for seed in worlds(20) {
            play(seed, Chaos::default(), |world| {
                wait(world, 5);
                let id = world.want("second", flavour, false);
                world.settle();
                world.check();
                let last = world.last_heard(id);
                let is_second = !BAD.contains(&flavour) && flavour != DiesLater;
                assert_eq!(last.problem.is_none(), is_second);
                // Its host has worked, so what it did went back like with any other version.
                let has_worked = matches!(flavour, DiesLater | BadWindow | FailsOnProbation);
                assert_eq!(last.was_fine, has_worked);
                let name = if is_second { "second" } else { "first" };
                assert_eq!(world.state().current, Some(version(name)));
                // The old version has never stopped while the new one was only checked.
                if matches!(flavour, Damaged | CantStart | DiesAtOnce | NeverReady) {
                    assert_eq!(world.hosts[0].number, 1);
                }
            });
        }
    }
}

#[test]
fn a_good_version_wins_whatever_happens_to_the_others() {
    for seed in worlds(400) {
        let chaos = Chaos {
            supervisor: 5 + seed % 40,
            old_host: [0, 300][seed as usize % 2],
            ..Chaos::default()
        };
        play(seed, chaos, |world| {
            wait(world, 3);
            // An agent can also build the same as somebody before.
            let is_again = |number: u64| seed % 3 == 0 && number == 1;
            if is_again(1) {
                world.want("second", Good, false);
                world.settle();
                world.chaos = chaos;
            }
            let mut good = Vec::new();
            for number in 0..3 {
                let flavour = match world.random.once_in(3) && !is_again(number) {
                    true => world.random.pick(&BAD),
                    false => Good,
                };
                let name = match is_again(number) {
                    true => "first".into(),
                    false => format!("number {number}"),
                };
                if world.random.once_in(2) {
                    world.takers.insert(name.clone());
                }
                let id = world.want(&name, flavour, false);
                if flavour == Good {
                    good.push(id);
                }
                let pause = world.random.below(30);
                wait(world, pause);
            }
            wait(world, 60);
            world.settle();
            world.check();
            for id in good {
                let mut heard = world.heard.iter();
                let ended = heard.find(|it| it.id == id).unwrap();
                assert_eq!(ended.problem, None);
            }
        });
    }
}
#[test]
fn sepulkit_always_comes_back() {
    for seed in worlds(600) {
        let mut random = Random(!seed);
        let mut rare = |from: u64, to: u64| match random.once_in(3) {
            true => 0,
            false => from + random.below(to - from),
        };
        let chaos = Chaos {
            supervisor: rare(10, 300),
            host: rare(200, 2000),
            old_host: 0,
            power: rare(500, 4000),
            full_disk: rare(100, 1000),
            connection: rare(100, 1000),
            back: rare(400, 4000),
            end: rare(400, 4000),
        };
        play(seed, chaos, |world| {
            for number in 0..1 + world.random.below(4) {
                let pause = world.random.below(30);
                wait(world, pause);
                let all = [&BAD[..], &FINE[..], &[Good; 9][..]].concat();
                let flavour = world.random.pick(&all);
                let at_once = world.random.once_in(4);
                let name = format!("number {number}");
                if world.random.once_in(2) {
                    world.takers.insert(name.clone());
                }
                world.want(&name, flavour, at_once);
            }
            wait(world, 60);
            world.settle();
            world.check();
        });
    }
}

#[test]
fn an_old_host_that_starts_again_during_a_change_isnt_interrupted() {
    for seed in worlds(500) {
        play(seed, Chaos::default(), |world| {
            world.settle();
            world.want("second", Good, false);
            while world.coming.is_empty() {
                world.tick();
            }
            // Both are ready at about the same time then.
            world.exit(0, End::Crashed("It was killed.".into()));
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(version("second")));
        });
    }
}

#[test]
fn ten_changes_in_a_row_work_like_one() {
    for seed in worlds(20) {
        play(seed, Chaos::default(), |world| {
            wait(world, 3);
            for number in 0..10 {
                let name = format!("number {number}");
                world.want(&name, Good, false);
                world.settle();
                world.check();
                assert_eq!(world.state().current, Some(version(&name)));
            }
        });
    }
}

#[test]
fn the_user_can_go_back_by_hand() {
    for seed in worlds(50) {
        play(seed, Chaos::default(), |world| {
            wait(world, 3);
            // In the middle of a change.
            world.want("second", Good, false);
            wait(world, seed % 25);
            world.want("third", Good, false);
            world.go_back(Uuid::from_u128(1), None, false);
            let was_changing = world.state().change.is_some();
            let was_empty = world.state().before.is_empty();
            world.settle();
            let current = world.state().current.clone().unwrap().name;
            if was_changing {
                assert_ne!(current, "second");
            }
            // The one that's still waiting doesn't come as a surprise.
            let third = world.requests[1].id;
            let third = world.heard.iter().find(|it| it.id == third).unwrap();
            assert!(third.problem.is_some() || was_empty || current == "third");
            let end = world.state().end_of(Uuid::from_u128(1));
            assert_eq!(end, world.has_gone_back.then_some(None));
            world.check();
        });
    }
}

/// Something seems wrong, so the user goes back, tries the version once more, and goes back again, at
/// any moment. That leads to the one that ran last, whatever has counted before. So does the way back
/// without anybody.
#[test]
fn a_second_try_doesnt_hide_the_last_version() {
    let back = |world: &mut World| {
        let id = Uuid::from_u128(u128::from(world.random.next()));
        while !world.disk.has_heard_of(id) {
            world.go_back(id, None, false);
            world.tick();
        }
    };
    for seed in worlds(100) {
        let chaos = Chaos {
            supervisor: [0, 5 + seed % 40][seed as usize % 2],
            ..Chaos::default()
        };
        play(seed, chaos, |world| {
            let names = ["first", "second", "third"];
            for name in &names[1..] {
                world.want(name, Good, false);
                world.settle();
            }
            for _ in 0..world.random.below(3) {
                back(world);
                world.settle();
            }
            world.chaos = chaos;
            let last = world.state().current.clone().unwrap();
            let others = names.into_iter().filter(|name| *name != last.name);
            let again = world.random.pick(&others.collect::<Vec<_>>());
            let flavour = world.random.pick(&[Good, Good, Good, DiesLater]);
            world.want(again, flavour, false);
            while world.disk.change.is_none() {
                world.tick();
            }
            if flavour == Good {
                let pause = world.random.below(25);
                wait(world, pause);
                back(world);
            }
            wait(world, 60);
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(last));
            // And all of them are still there.
            let mut seen = HashSet::new();
            while flavour == Good && seen.insert(world.state().current.clone()) {
                back(world);
                world.settle();
            }
            assert_eq!(seen.len(), if flavour == Good { 3 } else { 0 });
        });
    }
}

/// The user says it twice, and the second time without any patience.
#[test]
fn going_back_can_be_hurried() {
    for name in [None, Some("first")] {
        play(1, Chaos::default(), |world| {
            wait(world, 3);
            world.want("second", Good, false);
            world.settle();
            let start = world.now;
            world.run_command(0, start + Duration::from_secs(300));
            let [slow, fast, again] = [1, 2, 3].map(Uuid::from_u128);
            world.go_back(slow, name, false);
            wait(world, 30);
            let stage = world.state().change.as_ref().unwrap().stage;
            assert_eq!(stage, Stage::Pausing);
            world.go_back(fast, name, true);
            world.settle();
            world.check();
            assert!(world.now < start + Duration::from_secs(120));
            assert_eq!(world.state().current, Some(version("first")));
            assert_eq!(world.state().end_of(slow), Some(None));
            assert_eq!(world.state().end_of(fast), Some(None));

            // And back to where it came from, also during the probation.
            world.go_back(again, None, false);
            while !matches!(&world.state().change, Some(it) if it.stage == Stage::Probation) {
                world.tick();
            }
            world.go_back(Uuid::from_u128(4), None, false);
            world.settle();
            assert_eq!(world.state().current, Some(version("first")));
            assert!(world.state().end_of(again).unwrap().is_some());
            assert_eq!(world.state().end_of(Uuid::from_u128(4)), Some(None));
        });
    }
}

/// Memory is full, for example, or a backup has a file. No version could work then.
#[test]
fn a_problem_of_the_system_doesnt_cost_the_user_all_versions() {
    for (seconds, expected) in [(1, "fourth"), (4, "fourth"), (15, "third"), (30, "second")] {
        play(1, Chaos::default(), |world| {
            for name in ["second", "third", "fourth"] {
                wait(world, 3);
                world.want(name, Good, false);
                world.settle();
            }
            world.nothing_starts = true;
            world.exit(0, End::Crashed("It was killed.".into()));
            wait(world, seconds);
            world.nothing_starts = false;
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(version(expected)));
        });
    }
}

#[test]
fn whoever_waits_for_a_host_only_hears_about_a_lasting_problem() {
    let problem = |world: &World| {
        let supervisor = world.supervisor.as_ref().unwrap();
        supervisor.machine.lasting_problem().map(str::to_owned)
    };
    play(1, Chaos::default(), |world| {
        world.settle();
        // Somebody kills it twice, and the next one is always on its way.
        for _ in 0..2 {
            world.exit(0, End::Crashed("It was killed.".into()));
            while !world.is_settled() {
                world.tick();
                assert_eq!(problem(world), None);
            }
        }
        world.nothing_starts = true;
        world.exit(0, End::Crashed("It was killed.".into()));
        wait(world, 9);
        assert_eq!(problem(world), None);
        wait(world, 2);
        assert!(problem(world).unwrap().contains("no such program"));
        world.nothing_starts = false;
        world.settle();
        assert_eq!(problem(world), None);
    });
    // Somebody kills it while another version comes. As soon as the next one works, that's over, however long it has to
    // wait for a command.
    for ticks in 0..100 {
        play(1, Chaos::default(), |world| {
            world.settle();
            world.want("second", Good, false);
            (0..ticks).for_each(|_| world.tick());
            world.exit(0, End::Crashed("It was killed.".into()));
            world.start_film();
            wait(world, 20);
            assert_eq!(problem(world), None);
        });
    }
}

#[test]
fn a_change_waits_for_commands_and_can_be_hurried() {
    let end = |at_once: bool| {
        let world = play(1, Chaos::default(), |world| {
            wait(world, 5);
            world.run_command(0, Duration::from_secs(300));
            let id = world.want("second", Good, false);
            wait(world, 60);
            let stage = world.state().change.as_ref().unwrap().stage;
            assert_eq!(stage, Stage::Pausing);
            if at_once {
                world.asks.push(Request {
                    id,
                    to: version("second"),
                    at_once,
                    is_way_back: false,
                });
            }
            world.settle();
            world.check();
        });
        world.now
    };
    assert!(end(false) > Duration::from_secs(300));
    assert!(end(true) < Duration::from_secs(120));
}

/// Also if one supervisor after the other is killed in the middle of it.
#[test]
fn commands_go_on_in_the_next_version() {
    for seed in worlds(300) {
        let chaos = Chaos {
            supervisor: 5 + seed % 40,
            ..Chaos::default()
        };
        play(seed, chaos, |world| {
            world.start_film();
            for number in 0..3 {
                let name = format!("number {number}");
                world.takers.insert(name.clone());
                let at_once = world.random.once_in(2);
                world.want(&name, Good, at_once);
                let pause = world.random.below(30);
                wait(world, pause);
            }
            wait(world, 60);
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(version("number 2")));
            world.check_film();
        });
    }
}

/// At any moment of the change, and also if nothing but its window is broken, or if it can't talk to
/// models. Sometimes, the user wants the version before the last one.
#[test]
fn commands_come_back_from_a_version_that_nobody_wants() {
    for seed in worlds(600) {
        let chaos = Chaos {
            supervisor: [0, 5 + seed % 40][seed as usize % 2],
            ..Chaos::default()
        };
        play(seed, chaos, |world| {
            let names = ["first", "second", "new"];
            world.takers.extend(names.map(Into::into));
            world.start_film();
            let goes_further = world.random.once_in(3);
            if goes_further {
                world.want("second", Good, false);
                world.settle();
                world.chaos = chaos;
            }
            let flavour = world
                .random
                .pick(&[Good, Good, BadWindow, FailsOnProbation]);
            let is_good = flavour == Good;
            let is_hasty = world.random.once_in(4);
            let new = world.want("new", flavour, is_hasty);
            while world.disk.change.is_none() {
                world.tick();
            }
            let back = Uuid::from_u128(1);
            if is_good {
                let start = world.now + world.random.time(0..25_000);
                let at_once = world.random.once_in(4);
                let to = goes_further.then_some("first");
                while world.now < start || !world.disk.has_heard_of(back) {
                    world.tick();
                    if world.now >= start {
                        world.go_back(back, to, at_once);
                    }
                }
                // Whoever says it twice still means the same.
                let change = world.state().change.as_ref();
                if change.is_some_and(|change| change.undoes.is_some()) {
                    world.go_back(Uuid::from_u128(2), to, false);
                }
            }
            wait(world, 60);
            world.settle();
            world.check();
            world.check_film();
            let last_one = goes_further && !is_good;
            let expected = if last_one { "second" } else { "first" };
            assert_eq!(world.state().current, Some(version(expected)));
            if is_good {
                assert_eq!(world.state().end_of(back), Some(None));
            }
            // After the probation, nobody has to hear that the user wants something else.
            let last = world.last_heard(new);
            let was_undone = last.problem.is_some();
            assert_eq!(last.is_wanted, is_good && was_undone);
            // Nobody hears that all is well with a version which is about to go.
            let is_fine = |it: &Outcome| it.id == new && it.problem.is_none();
            assert_eq!(world.heard.iter().any(is_fine), !was_undone);
            // It was never more than an attempt then, and nobody goes back to that.
            let counted = world.state().before.contains(&version("new"));
            assert_eq!(counted, !was_undone);
            // Only the version that has just worked doesn't have to show that it does.
            let check = r#"Check(Version { name: "first""#;
            let was_checked = world.trace.iter().any(|line| line.contains(check));
            let is_known = world.state().current == Some(version("second")) || !goes_further;
            assert_eq!(was_checked, !(is_known && was_undone));
        });
    }
}

/// It can't do its work any more. So nobody waits for what runs in it, although the user would have.
#[test]
fn a_version_can_fail_on_its_way_out() {
    for seed in worlds(100) {
        play(seed, Chaos::default(), |world| {
            wait(world, 5);
            world.want("new", FailsOnProbation, false);
            let is_it = |host: &Host| host.version == version("new") && works(&host.phase);
            while !world.hosts.iter().any(is_it) {
                world.tick();
            }
            world.start_film();
            world.go_back(Uuid::from_u128(1), None, false);
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(version("first")));
        });
    }
}

/// It has just worked. So whatever happens to its host, the version that nobody wants doesn't stay,
/// and it isn't started again either.
#[test]
fn whoever_comes_back_gets_another_try() {
    let kill = |world: &mut World, number: u32, name: &str| {
        let index = loop {
            let mut hosts = world.hosts.iter();
            if let Some(index) = hosts.position(|host| host.number == number) {
                break index;
            }
            world.tick();
        };
        assert_eq!(world.hosts[index].version, version(name));
        world.exit(index, End::Crashed("It was killed.".into()));
    };
    for both_crash in [false, true] {
        play(1, Chaos::default(), |world| {
            world.settle();
            world.want("second", NeverProven, false);
            while !matches!(&world.state().change, Some(it) if it.stage == Stage::Probation) {
                world.tick();
            }
            world.go_back(Uuid::from_u128(1), None, false);
            kill(world, 3, "first");
            if both_crash {
                kill(world, 2, "second");
            }
            kill(world, 4, "first");
            world.settle();
            world.check();
            assert_eq!(world.state().current, Some(version("first")));
            assert_eq!((world.processes, world.hosts[0].number), (5, 5));
        });
    }
}
#[test]
fn what_works_counts_if_the_state_is_lost() {
    play(1, Chaos::default(), |world| {
        wait(world, 3);
        world.want("second", Good, false);
        world.settle();
        let number = world.hosts[0].number;
        world.kill_supervisor();
        // Somebody has guessed wrong.
        let guess = State {
            current: Some(version("first")),
            before: vec![version("second")],
            ..State::default()
        };
        world.start_supervisor();
        let found = Found::Guessed(guess);
        let machine = Machine::new(world.limits.clone(), found, 7, |_| true);
        world.supervisor.as_mut().unwrap().machine = machine;
        world.settle();
        world.check();
        assert_eq!(world.state().current, Some(version("second")));
        assert_eq!(world.state().before, [version("first")]);
        assert_eq!(world.hosts[0].number, number);
    });
}
