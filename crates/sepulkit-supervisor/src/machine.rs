//! Decides what the supervisor does, without doing anything itself.
//!
//! Whoever drives a [`Machine`] tells it what has happened, with [`Machine::handle`], and then does
//! what [`Machine::advance`] says. It never waits for anything, and it reads no clock. Each time,
//! it looks at the situation as it is, and not at what has led there. So after a supervisor was
//! killed, the next one goes on with the same rules, wherever that was.
//!
//! # A change
//!
//! | [`Stage`] | What happens | What ends it |
//! |---|---|---|
//! | `Checking` | The new version shows that it can start. The old one works on | The new host is ready |
//! | `Pausing` | The old host starts nothing new, and waits for what can't [move](Heir) | Nothing like that runs any more |
//! | `Leaving` | The old host gives its commands to the new one, and closes everything | It's gone |
//! | `TakingOver` | The new host opens the sessions | Clients can connect |
//! | `Probation` | The new host works, and is watched | Some time, and a [proof](Input::Proven) |
//! | `GoingBack` | The new version has failed, or somebody doesn't want it | Its host is gone |
//!
//! Until the end of the probation, the old version is the current one. So whatever fails, and
//! wherever, there's only one way back.
//!
//! As soon as the old host has to end, the new one has its commands. So if the new version works, but
//! has to go all the same, it isn't just ended. That's so if somebody wants the old one back, or if
//! its window doesn't work. Then its probation is over, and a [change](Change::undoes) like any other
//! one leads back. If its host says by itself that it has failed, it's the same, but in a hurry.
//!
//! If the old host dies on the way, its commands are gone with it, and there's nothing left to wait
//! for. If the new one dies while nobody watches, for example because the power failed, that isn't
//! its fault, and it gets another try.

use std::{collections::VecDeque, time::Duration};

use uuid::Uuid;

use crate::{
    message::{Heir, Order, Phase},
    state::{
        Change, Known, Outcome, Process, Request, Stage, State, TOO_LATE, Version, WANTED_BACK,
    },
};

/// During a change. Otherwise, a computer that runs on battery should be left alone.
const PING_EVERY: Duration = Duration::from_millis(500);
const PING_RARELY: Duration = Duration::from_secs(5);

/// How long to wait for a host that may be there although nobody has heard from it.
const RUMOUR: Duration = Duration::from_secs(3);

/// So many times in a row, a host may say that another one uses the folder. After that, it's just
/// an exit code that means something else.
const MOST_REFUSALS: u32 = 5;

/// How long everything may take.
///
/// All of it is measured in time in which the supervisor could run itself. So nobody gets the blame
/// if the computer was asleep, or too busy for all of us.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Until a new version is ready. The old one works on, so there's no hurry. The first start of
    /// a program that the virus scanner doesn't know took up to 13 s on a busy computer.
    pub check: Duration,
    /// Until a host has connected after its start, or got on with starting.
    pub start: Duration,
    /// Until a host has closed everything and ended. It gives itself 28 s for the sessions, 3 s to
    /// hand over commands, and up to 5 s for the rest.
    pub leave: Duration,
    /// How long a host may be busy with one step while it takes over, and with all of them. It has
    /// the commands of the last one by then, so this is generous as well.
    pub step: Duration,
    pub take_over: Duration,
    /// How long a new version is watched at least.
    pub probation: Duration,
    /// How long to wait for the proof that everything works. Without one, the version counts all
    /// the same: maybe there's just no network.
    pub proof: Duration,
    /// How long a host may be stuck, or not answer. Generous, because ending it also ends its
    /// commands. On probation, it has those of the last one.
    pub silence: Duration,
    /// So many failures within this time, and the version before comes back.
    pub failures: usize,
    pub failing: Duration,
    /// But not before it has failed for this long. Something else may be wrong for a moment.
    pub trouble: Duration,
    /// Whoever waits for a host hears about a problem if none has worked for this long. Until then,
    /// it may well be over in a moment: another host starts, or the version before comes back.
    pub repair: Duration,
    /// The pause before the third start in a row. The second one comes at once, and later ones take
    /// longer and longer.
    pub pause: Duration,
    pub longest_pause: Duration,
    /// How often a new version may start to take over, if it was gone while nobody watched. And how
    /// often one may start that comes back, whatever happens to it.
    pub tries: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            check: Duration::from_secs(180),
            start: Duration::from_secs(60),
            leave: Duration::from_secs(40),
            step: Duration::from_secs(30),
            take_over: Duration::from_secs(120),
            probation: Duration::from_secs(10),
            proof: Duration::from_secs(600),
            silence: Duration::from_secs(30),
            failures: 3,
            failing: Duration::from_secs(600),
            trouble: Duration::from_secs(5),
            repair: Duration::from_secs(10),
            pause: Duration::from_millis(200),
            longest_pause: Duration::from_secs(10),
            tries: 3,
        }
    }
}

/// Something that has happened.
#[derive(Clone, Debug)]
pub enum Input {
    /// A host has connected, maybe once more.
    Linked {
        known: Known,
        phase: Phase,
        is_proven: bool,
    },
    Unlinked(Uuid),
    Now(Uuid, Phase),
    /// The answer to [`Action::Ping`].
    Pong {
        instance: Uuid,
        number: u64,
        /// How long ago it was free for the last time.
        free: Duration,
        doing: Option<String>,
    },
    /// The agent goes on in the new version, and so does the window.
    Proven(Uuid),
    /// The user wants this host to end, and no other one to start.
    Leaving(Uuid),
    /// The system has started a host.
    Started(Uuid, Process),
    /// It hasn't, for this reason.
    NotStarted(Uuid, String),
    /// A host is gone.
    Exited(Uuid, End),
    /// What came of [`Action::Check`].
    Checked(Version, Result<(), String>),
    /// The answer to [`Action::WaitForFolder`].
    FolderIsFree,
    /// Somebody wants another version. Asking again with the same ID does no harm.
    Wanted(Request),
    /// Nobody wants that any more. It doesn't count if the old host is about to end already.
    CalledOff(Uuid),
    /// The window of this version doesn't work. Saying it again with the same ID does no harm.
    WindowFailed {
        id: Uuid,
        version: Version,
        problem: String,
    },
    /// Everything should end.
    End,
}

/// How a host has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Nobody wanted that. In words.
    Crashed(String),
    /// Another host uses the folder.
    InUse,
    /// No version could run here, for this reason. For example because the disk is full.
    CantRunHere(String),
    /// By itself, without a problem. Somebody must have wanted it.
    Fine,
}

/// Something to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Answered with [`Input::NotStarted`], or with [`Input::Started`] and one day with
    /// [`Input::Exited`].
    Start {
        instance: Uuid,
        version: Version,
        /// It should find out first whether everything works.
        is_new: bool,
    },
    /// At once, without asking it. If it's just being started, as soon as that's done.
    Kill(Uuid),
    Tell {
        instance: Uuid,
        order: Order,
        heir: Option<Heir>,
    },
    Ping(Uuid, u64),
    /// Tells the host how a change has ended. It hears the same ones each time it connects.
    Report(Uuid, Outcome),
    /// Tells the host that its version isn't on probation any more.
    Trust(Uuid),
    /// Finds out whether a version is whole, and whether its other programs can start.
    Check(Version),
    /// Another host has the folder, or may have it. Says when it's free.
    WaitForFolder,
    /// Deletes versions that nobody needs any more, and brings the launchers up to date.
    TidyUp,
    /// Nothing is left to do.
    Exit,
}

#[derive(Clone, Debug)]
struct Host {
    known: Known,
    /// The last supervisor was about to start it. Nobody knows whether it did.
    is_rumour: bool,
    /// It has never connected, so it can't have done anything yet.
    is_fresh: bool,
    is_linked: bool,
    phase: Phase,
    /// Clients could connect to it once, so it may have something to hand over.
    has_worked: bool,
    is_proven: bool,
    is_trusted: bool,
    /// What it was told last over this connection.
    told: Option<Order>,
    /// The outcomes that it was told over this connection.
    reported: Vec<Outcome>,
    /// When the first ping was sent that it hasn't answered.
    asked: Option<Duration>,
    /// It has got on with something at this time, or later.
    active: Duration,
    /// The same, but only if it has said so itself.
    free: Option<Duration>,
    doing: Option<String>,
    /// It may be without a connection until then.
    quiet_until: Duration,
    /// Since when it should end.
    leaving: Option<Duration>,
    /// Why it was killed. It may not be gone yet.
    killed: Option<String>,
}

impl Host {
    fn new(known: Known, now: Duration, patience: Duration) -> Self {
        Self {
            known,
            is_rumour: false,
            is_fresh: false,
            is_linked: false,
            phase: Phase::Starting,
            has_worked: false,
            is_proven: false,
            is_trusted: false,
            told: None,
            reported: Vec::new(),
            asked: None,
            active: now,
            free: None,
            doing: None,
            quiet_until: now + patience,
            leaving: None,
            killed: None,
        }
    }

    fn is(&self, instance: Uuid) -> bool {
        self.known.instance == instance
    }

    /// Whether clients can connect to it.
    fn works(&self) -> bool {
        matches!(self.phase, Phase::Serving | Phase::Pausing | Phase::Paused)
    }

    fn is_ready(&self) -> bool {
        self.is_linked && self.phase == Phase::Ready
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// Has the sessions, or gets them back.
    Active,
    /// Gets them if all goes well.
    Candidate,
}

#[derive(Clone, Debug, PartialEq)]
enum Check {
    NotYet,
    Running,
    Done(Result<(), String>),
}

/// Where a state comes from.
#[derive(Clone, Debug)]
pub enum Found {
    OnDisk(State),
    /// There was none, or nobody can read it.
    Guessed(State),
}

/// See the [module documentation](self).
#[derive(Clone, Debug)]
pub struct Machine {
    limits: Limits,
    state: State,
    /// What's on the disk.
    saved: Option<State>,
    /// The time in which this supervisor could run.
    now: Duration,
    /// In milliseconds since 1970.
    wall: u64,
    /// For new IDs.
    seed: u128,
    count: u128,
    active: Option<Host>,
    candidate: Option<Host>,
    /// Hosts that the state doesn't know. They get a role, or have to go.
    strangers: Vec<Host>,
    /// There was no state, so the current version is only the most likely one.
    is_guess: bool,
    check: Check,
    /// Since when the change has been at this stage.
    since: Duration,
    /// When the current version has failed.
    failures: VecDeque<Duration>,
    /// When any version has failed that counted then. If several of them do, something else may be
    /// wrong, and that needs time and no other version.
    all_failures: VecDeque<Duration>,
    /// How often in a row a host has said that the folder is in use.
    refusals: u32,
    /// Why there's no host that works, and since when.
    problem: Option<(String, Duration)>,
    /// The current version may start again then.
    not_before: Duration,
    is_folder_taken: bool,
    last_ping: Option<Duration>,
    is_ending: bool,
    /// Since when no host is left at the end.
    alone: Option<Duration>,
    has_ended: bool,
    actions: Vec<Action>,
}

impl Machine {
    /// Goes on from a state, which has to have a current version. `lives` says whether a process is
    /// still there. `seed` should be random, except in tests.
    pub fn new(limits: Limits, found: Found, seed: u128, lives: impl Fn(&Process) -> bool) -> Self {
        let (state, is_guess) = match found {
            Found::OnDisk(state) => (state, false),
            Found::Guessed(state) => (state, true),
        };
        let mut machine = Self {
            limits,
            saved: (!is_guess).then(|| state.clone()),
            state,
            now: Duration::ZERO,
            wall: 0,
            seed,
            count: 0,
            active: None,
            candidate: None,
            strangers: Vec::new(),
            is_guess,
            check: Check::NotYet,
            since: Duration::ZERO,
            failures: VecDeque::new(),
            all_failures: VecDeque::new(),
            refusals: 0,
            problem: None,
            not_before: Duration::ZERO,
            is_folder_taken: false,
            last_ping: None,
            is_ending: false,
            alone: None,
            has_ended: false,
            actions: Vec::new(),
        };
        let silence = machine.limits.silence;
        let find = |known: &Option<Known>| {
            let known = known.clone()?;
            let is_rumour = known.process.is_none();
            if known.process.is_some_and(|process| !lives(&process)) {
                return None;
            }
            // If it was started after all, it connects soon. If it takes longer, there are two for a
            // moment, but only one of them can have the folder.
            let patience = if is_rumour { RUMOUR } else { silence };
            let mut host = Host::new(known, Duration::ZERO, patience);
            host.is_rumour = is_rumour;
            Some(host)
        };
        machine.active = find(&machine.state.active);
        machine.candidate = find(&machine.state.candidate);
        // The last supervisor may have told it so already.
        let leaves = match machine.stage() {
            Some(Stage::Leaving) => machine.active.as_mut(),
            Some(Stage::GoingBack) => machine.candidate.as_mut(),
            _ => None,
        };
        if let Some(host) = leaves.filter(|host| !host.is_rumour) {
            host.leaving = Some(Duration::ZERO);
        }
        machine.note(Role::Active);
        machine.note(Role::Candidate);
        machine
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// What's on the disk. Nobody should rely on more than that.
    pub fn saved(&self) -> Option<&State> {
        self.saved.as_ref()
    }

    /// For what only the driver knows, such as the process of the supervisor.
    pub fn state_mut(&mut self) -> &mut State {
        &mut self.state
    }

    /// What the host does that has the sessions. `None` if there's none.
    pub fn host(&self) -> Option<&Phase> {
        let candidate = self.candidate.as_ref().filter(|host| host.works());
        candidate.or(self.active.as_ref()).map(|host| &host.phase)
    }

    /// Why the last host had to end. `None` as soon as the next one works.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_ref().map(|(problem, _)| &**problem)
    }

    /// The same, but only if it has gone on for a while, see [`Limits::repair`].
    pub fn lasting_problem(&self) -> Option<&str> {
        let (_, since) = self.problem.as_ref()?;
        self.problem()
            .filter(|_| self.now >= *since + self.limits.repair)
    }

    fn note_problem(&mut self, problem: String) {
        let since = self.problem.take().map_or(self.now, |(_, since)| since);
        self.problem = Some((problem, since));
    }

    pub fn is_ending(&self) -> bool {
        self.is_ending
    }

    /// Whether the process of every host is known. If not, one is just being started, and this is no
    /// time for another supervisor.
    pub fn knows_all(&self) -> bool {
        let mut hosts = self.active.iter().chain(&self.candidate);
        hosts.all(|host| host.known.process.is_some())
    }

    /// Whether it's in order if this host ends. Somebody has told it to, maybe the last supervisor.
    pub fn may_end(&self, instance: Uuid) -> bool {
        let mut hosts = self.active.iter().chain(&self.candidate);
        hosts.any(|host| host.is(instance) && host.leaving.is_some())
    }

    /// Whether nothing is going on that needs a closer look.
    pub fn is_quiet(&self) -> bool {
        let is_fine = |host: &Host| host.is_linked && host.phase == Phase::Serving;
        self.state.change.is_none()
            && self.strangers.is_empty()
            && !self.is_ending
            && self.active.as_ref().is_some_and(is_fine)
    }

    /// The same programs are in another folder as well, which nobody changes. So that's the one to
    /// go back to.
    pub fn keep(&mut self, version: &Version, copy: &Version) {
        let state = &mut self.state;
        let changes = state.change.iter_mut();
        let changes = changes.flat_map(|change| [&mut change.from, &mut change.request.to]);
        let known = state.active.iter_mut().chain(&mut state.candidate);
        let hosts = self.active.iter_mut().chain(&mut self.candidate);
        let hosts = hosts.map(|host| &mut host.known);
        let all = (state.current.iter_mut())
            .chain(&mut state.before)
            .chain(&mut state.supervisor)
            .chain(state.waiting.iter_mut().map(|request| &mut request.to))
            .chain(known.chain(hosts).map(|known| &mut known.version))
            .chain(changes);
        for it in all.filter(|it| *it == version) {
            it.clone_from(copy);
        }
    }

    /// These are about to be deleted. As soon as that's saved, nobody goes back to them any more.
    pub fn forget(&mut self, versions: &[Version]) {
        let before = &mut self.state.before;
        before.retain(|version| !versions.contains(version));
    }

    /// Back to an earlier version, or to the one before this. The error is for whoever wants it.
    pub fn go_back(&mut self, id: Uuid, to: Option<&str>, at_once: bool) -> Result<(), String> {
        let state = &mut self.state;
        if state.has_heard_of(id) {
            return Ok(());
        }
        let is_it = |version: &Version| to.is_none_or(|to| version.name == to);
        let from = state.change.as_ref().filter(|change| !change.is_open());
        let from = from.map(|change| change.from.clone());
        // It may be on its way back already, and this time the user is in a hurry.
        let change = state.change.iter_mut();
        let change = change
            .filter(|change| change.is_early())
            .map(|it| &mut it.request);
        let mut on_their_way = change.chain(&mut state.waiting);
        let same = on_their_way.find(|it| {
            let leads_back = from.as_ref() == Some(&it.to) || state.before.contains(&it.to);
            leads_back && is_it(&it.to)
        });
        if let Some(same) = same {
            same.at_once |= at_once;
            let of = same.id;
            state.echo(id, of, false);
            return Ok(());
        }
        let change = state.change.as_ref();
        let undone = change.filter(|change| is_it(&change.from));
        let to = match undone {
            Some(change) => change.from.clone(),
            None => state.find_before(to)?,
        };
        // Otherwise, the new host has the commands of the old one. So it first has to get going, and
        // then they can move back.
        let has_nothing = |change: &&Change| {
            change.is_open() || change.stage == Stage::GoingBack || self.candidate.is_none()
        };
        let undone = undone.filter(has_nothing).map(|change| change.request.id);
        // Whoever wants this doesn't want a surprise a moment later.
        self.drop_waiting(|_| true, TOO_LATE);
        match undone {
            Some(of) => {
                self.state.echo(id, of, true);
                self.undo(WANTED_BACK);
            }
            None => self.state.waiting.push(Request { id, to, at_once }),
        }
        Ok(())
    }

    pub fn handle(&mut self, input: Input) {
        match input {
            Input::Linked {
                known,
                phase,
                is_proven,
            } => self.linked(known, phase, is_proven),
            Input::Unlinked(instance) => {
                let strangers = &mut self.strangers;
                strangers.retain(|host| !host.is(instance) || host.leaving.is_some());
                let quiet_until = self.now + self.limits.silence;
                if let Some((_, host)) = self.find(instance) {
                    host.is_linked = false;
                    host.quiet_until = quiet_until;
                }
            }
            Input::Now(instance, phase) => {
                let now = self.now;
                let strangers = self.strangers.iter_mut();
                let hosts = strangers.chain(&mut self.active).chain(&mut self.candidate);
                for host in hosts.filter(|host| host.is(instance)) {
                    host.phase = phase.clone();
                    host.has_worked |= host.works();
                    host.active = now;
                }
            }
            Input::Pong {
                instance,
                number,
                free,
                doing,
            } => {
                if let Some((_, host)) = self.find(instance) {
                    host.asked = None;
                    // However long the answer took to get here, it was free at this time or later.
                    let free = Duration::from_millis(number).saturating_sub(free);
                    host.active = host.active.max(free);
                    host.free = host.free.max(Some(free));
                    host.doing = doing;
                }
            }
            Input::Proven(instance) => {
                if let Some((_, host)) = self.find(instance) {
                    host.is_proven = true;
                }
            }
            Input::Leaving(instance) => {
                self.is_ending |= self.find(instance).is_some();
            }
            Input::Started(instance, process) => {
                if let Some((role, host)) = self.find(instance) {
                    host.known.process = Some(process);
                    self.note(role);
                }
            }
            Input::NotStarted(instance, problem) => {
                self.gone(
                    instance,
                    End::Crashed(format!("It didn't start: {problem}")),
                );
            }
            Input::Exited(instance, end) => self.gone(instance, end),
            Input::Checked(version, result) => {
                let change = self.state.change.as_ref();
                let is_it = change.is_some_and(|change| change.request.to == version);
                if is_it && self.check == Check::Running {
                    self.check = Check::Done(result);
                }
            }
            Input::FolderIsFree => self.is_folder_taken = false,
            Input::Wanted(request) => self.wanted(request),
            Input::CalledOff(id) => self.call_off(id),
            Input::WindowFailed {
                id,
                version,
                problem,
            } => self.window_failed(id, &version, problem),
            Input::End => self.is_ending = true,
        }
    }

    /// Decides what to do now. The state is saved before that's returned, so it's safe to do. If
    /// that isn't possible, it does as much as it can without.
    ///
    /// `now` is the time in which the supervisor could run, and `wall` is in milliseconds since
    /// 1970.
    #[must_use]
    pub fn advance(
        &mut self,
        now: Duration,
        wall: u64,
        mut save: impl FnMut(&State) -> Result<(), String>,
    ) -> Vec<Action> {
        loop {
            let mut next = self.clone();
            let mut actions = next.decide(now, wall);
            if next.saved.as_ref() != Some(&next.state) {
                match save(&next.state) {
                    Ok(()) => next.saved = Some(next.state.clone()),
                    // Nothing has happened yet that can't be undone, so that's the safe way.
                    Err(problem) if self.may_call_off() => {
                        self.turn_back(format!("Sepulkit couldn't save how far it was: {problem}"));
                        continue;
                    }
                    // It's too late for that. If this supervisor is killed now, the next one only
                    // knows an earlier stage, and gets to an end from there. Maybe to another one,
                    // so nobody hears about this one yet.
                    Err(_) => {
                        let is_report = |action: &mut Action| matches!(action, Action::Report(..));
                        next.actions = actions.extract_if(.., is_report).collect();
                    }
                }
            }
            *self = next;
            return actions;
        }
    }

    /// Going back has to work whatever happens, so that isn't called off.
    fn may_call_off(&self) -> bool {
        let change = self.state.change.as_ref();
        change.is_some_and(|it| it.is_open() && !self.state.before.contains(&it.request.to))
    }

    fn decide(&mut self, now: Duration, wall: u64) -> Vec<Action> {
        (self.now, self.wall) = (now, wall);
        while self.step() {}
        self.ping();
        std::mem::take(&mut self.actions)
    }

    // What has happened.

    fn find(&mut self, instance: Uuid) -> Option<(Role, &mut Host)> {
        let active = self.active.iter_mut().map(|host| (Role::Active, host));
        let candidate = self.candidate.iter_mut();
        let candidate = candidate.map(|host| (Role::Candidate, host));
        let mut hosts = active.chain(candidate);
        hosts.find(|(_, host)| host.is(instance))
    }

    fn host_mut(&mut self, role: Role) -> &mut Option<Host> {
        match role {
            Role::Active => &mut self.active,
            Role::Candidate => &mut self.candidate,
        }
    }

    /// Puts it into the state.
    fn note(&mut self, role: Role) {
        let known = self.host_mut(role).as_ref().map(|host| host.known.clone());
        match role {
            Role::Active => self.state.active = known,
            Role::Candidate => self.state.candidate = known,
        }
    }

    fn stage(&self) -> Option<Stage> {
        self.state.change.as_ref().map(|change| change.stage)
    }

    fn linked(&mut self, known: Known, phase: Phase, is_proven: bool) {
        let now = self.now;
        let instance = known.instance;
        let mut stranger = Host::new(known.clone(), now, Duration::ZERO);
        let (is_known, host) = match self.find(instance) {
            Some((_, host)) => (true, host),
            None => (false, &mut stranger),
        };
        host.known.process = known.process;
        host.known.takes_commands = known.takes_commands;
        host.is_rumour = false;
        host.is_fresh = false;
        host.is_linked = true;
        host.phase = phase;
        // If it has failed, the last supervisor knew more. A host doesn't wait until somebody notices
        // that it can't even start.
        host.has_worked |= host.works() || matches!(host.phase, Phase::Failed(_));
        host.is_proven = is_proven;
        host.is_trusted = false;
        host.told = None;
        host.reported.clear();
        host.asked = None;
        host.active = now;
        self.note(Role::Active);
        self.note(Role::Candidate);
        if !is_known {
            let mut strangers = self.strangers.iter();
            let before = strangers.position(|host| host.is(instance));
            let before = before.map(|index| self.strangers.swap_remove(index));
            stranger.leaving = before.and_then(|host| host.leaving);
            // If it doesn't work, it waits for a supervisor that isn't there any more.
            if stranger.leaving.is_some() || !stranger.works() {
                return self.send_away(stranger);
            }
            self.strangers.push(stranger);
        }
    }

    fn wanted(&mut self, request: Request) {
        let change = self.state.change.iter_mut();
        let known = change
            .map(|change| &mut change.request)
            .chain(&mut self.state.waiting);
        for known in known.filter(|known| known.id == request.id) {
            known.at_once |= request.at_once;
        }
        if !self.state.has_heard_of(request.id) {
            self.state.waiting.push(request);
        }
    }

    fn call_off(&mut self, id: Uuid) {
        let problem = "The user has called it off.";
        self.drop_waiting(|request| request.id == id, problem);
        let change = self.state.change.as_ref();
        if change.is_some_and(|change| change.is_open() && change.request.id == id) {
            self.undo(problem);
        }
    }

    fn drop_waiting(&mut self, which: impl Fn(&Request) -> bool, problem: &str) {
        let waiting = &mut self.state.waiting;
        let dropped = waiting.extract_if(.., |request| which(request));
        for request in dropped.collect::<Vec<_>>() {
            let from = self.state.current.clone();
            self.state.remember(Outcome {
                id: request.id,
                from: from.unwrap_or_else(|| request.to.clone()),
                to: request.to,
                problem: Some(problem.into()),
                was_fine: false,
                has_worked: false,
                is_wanted: true,
                at: self.wall,
            });
        }
    }

    fn window_failed(&mut self, id: Uuid, version: &Version, problem: String) {
        if let Some(change) = &self.state.change {
            if change.request.to != *version {
                return;
            }
            let to = change.from.clone();
            // Without a host that works, nobody could tell. It may just not have connected yet.
            let works = matches!(change.stage, Stage::TakingOver | Stage::Probation);
            match works && self.candidate.is_some() {
                true => {
                    let at_once = false;
                    self.change_back(Request { id, to, at_once }, problem);
                }
                false => self.turn_back(problem),
            }
        } else if self.state.current.as_ref() == Some(version) && !self.state.has_heard_of(id) {
            // The version is in use already, so this is a change like any other one.
            if self.go_back(id, None, false).is_ok()
                && let Some(good) = self.state.before.first().cloned()
            {
                self.was_fine(good, version.clone(), problem);
            }
        }
    }

    fn gone(&mut self, instance: Uuid, end: End) {
        self.strangers.retain(|host| !host.is(instance));
        let Some((role, _)) = self.find(instance) else {
            return;
        };
        let Some(host) = self.host_mut(role).take() else {
            return;
        };
        self.note(role);
        if self.is_ending {
            if role == Role::Candidate
                && let Some(change) = &mut self.state.change
            {
                // It isn't its fault.
                change.tries = 0;
            }
            return;
        }
        if role == Role::Active && host.leaving.is_some() {
            return;
        }
        // Whoever was killed can't say why.
        let end = match host.killed {
            Some(problem) => End::Crashed(problem),
            None => end,
        };
        match (role, end) {
            (Role::Candidate, End::InUse) => {
                self.missed("Another host uses Sepulkit's folder.".into());
            }
            (Role::Candidate, End::Fine) => self.missed("It ended by itself.".into()),
            (Role::Candidate, End::Crashed(problem) | End::CantRunHere(problem)) => {
                self.missed(problem);
            }
            (Role::Active, End::InUse) if self.refusals < MOST_REFUSALS => {
                self.refusals += 1;
                self.is_folder_taken = true;
                self.actions.push(Action::WaitForFolder);
            }
            (Role::Active, End::InUse) => {
                self.failed("It says that another host uses Sepulkit's folder.".into());
            }
            (Role::Active, End::Fine) => self.is_ending = true,
            // Another version would have the same trouble.
            (Role::Active, End::CantRunHere(problem)) => {
                self.note_problem(problem);
                self.not_before = self.now + self.limits.longest_pause / 4;
            }
            (Role::Active, End::Crashed(problem)) => self.failed(problem),
        }
    }

    /// The host of the new version is gone.
    fn missed(&mut self, problem: String) {
        let limit = self.limits.tries;
        match &mut self.state.change {
            // This version has worked until a moment ago, so it was probably something else. If the
            // other host has to end already, there's no way but forward.
            Some(change) if change.undoes.is_some() && change.stage != Stage::GoingBack => {
                change.tries += 1;
                if change.is_open() && change.tries >= limit {
                    self.turn_back(problem);
                }
            }
            _ => self.turn_back(problem),
        }
    }

    /// The current version has failed. The first restart comes at once, then the pauses grow. If it
    /// goes on like this, the version before comes back: no probation can find everything.
    fn failed(&mut self, problem: String) {
        let now = self.now;
        let failing = self.limits.failing;
        for failures in [&mut self.failures, &mut self.all_failures] {
            failures.push_back(now);
            failures.retain(|at| now.saturating_sub(*at) < failing);
        }
        let count = self.failures.len();
        let doublings = self.all_failures.len().saturating_sub(2).min(10) as u32;
        let pause = match self.all_failures.len() {
            0 | 1 => Duration::ZERO,
            _ => self.limits.pause * 2_u32.pow(doublings),
        };
        self.not_before = now + pause.min(self.limits.longest_pause);
        self.note_problem(problem.clone());
        let first = self.failures.front().copied().unwrap_or(now);
        let is_over = count >= self.limits.failures && now >= first + self.limits.trouble;
        // During a change, another version is on its way.
        if is_over && self.state.change.is_none() {
            self.revert(&format!(
                "It failed {count} times in a short time. The last time: {problem}"
            ));
        }
    }

    /// The version before counts again, if there's one. Nothing of this one runs any more, so
    /// there's no need for a change.
    fn revert(&mut self, problem: &str) {
        if self.state.before.is_empty() {
            return;
        }
        let good = self.state.before.remove(0);
        if let Some(bad) = self.state.current.replace(good.clone()) {
            self.was_fine(good, bad, problem.to_owned());
        }
        self.state.since = self.wall;
        let count = self.failures.len();
        self.failures.clear();
        // The first one that comes back should be there at once. If that one fails as well, the
        // pauses go on growing.
        if self.all_failures.len() == count {
            self.not_before = self.now;
        }
        self.actions.push(Action::TidyUp);
    }

    /// A version had to go which had passed its probation.
    fn was_fine(&mut self, good: Version, bad: Version, problem: String) {
        let id = self.new_id();
        self.state.had_to_go(good, bad, problem, self.wall, id);
    }

    fn new_id(&mut self) -> Uuid {
        self.count += 1;
        Uuid::from_u128(self.seed.wrapping_add(self.count))
    }

    // What to do now.

    /// Does one thing. Returns whether there may be more to do.
    fn step(&mut self) -> bool {
        self.look_after_strangers();
        if self.look_after(Role::Active) || self.look_after(Role::Candidate) {
            return true;
        }
        self.report();
        if self.is_ending {
            return self.end();
        }
        self.trust();
        let Some(change) = &self.state.change else {
            return self.work_alone();
        };
        let (stage, to) = (change.stage, change.request.to.clone());
        let is_early = matches!(stage, Stage::Checking | Stage::Pausing | Stage::Leaving);
        let candidate = self.candidate.as_ref();
        let has_begun = |host: &Host| host.works() || host.phase == Phase::TakingOver;
        if is_early && candidate.is_some_and(has_begun) {
            // The last supervisor got further than it could save.
            return self.replace();
        }
        if is_early && self.active.is_none() && self.adopt(Role::Active) {
            // Nobody has asked this one yet to finish what it's doing.
            return stage != Stage::Leaving || self.enter(Stage::Pausing);
        }
        match stage {
            Stage::Checking => self.check(to),
            Stage::Pausing => self.pause(),
            Stage::Leaving => match &self.active {
                None => self.replace(),
                Some(_) => self.let_go(Role::Active),
            },
            Stage::TakingOver => self.take_over(to),
            Stage::Probation => self.watch(),
            Stage::GoingBack => match &self.candidate {
                None => self.finish(),
                Some(_) => self.let_go(Role::Candidate),
            },
        }
    }

    fn send_away(&mut self, mut stranger: Host) {
        self.actions.push(Action::Tell {
            instance: stranger.known.instance,
            order: Order::End,
            heir: None,
        });
        stranger.leaving.get_or_insert(self.now);
        self.strangers.push(stranger);
    }

    fn look_after_strangers(&mut self) {
        let end = self.now.saturating_sub(self.limits.leave);
        for host in &mut self.strangers {
            let is_late = host.leaving.is_some_and(|since| since < end);
            if is_late && host.killed.is_none() {
                host.killed = Some("It didn't end in time.".into());
                self.actions.push(Action::Kill(host.known.instance));
            }
        }
    }

    /// Kills a host if something is wrong with it.
    fn look_after(&mut self, role: Role) -> bool {
        let (now, limits) = (self.now, self.limits.clone());
        let (is_undoing, stage) = (self.is_undoing(), self.stage());
        let Some(host) = self.host_mut(role) else {
            return false;
        };
        if host.killed.is_some() {
            return false;
        }
        if host.is_rumour && now > host.quiet_until {
            *self.host_mut(role) = None;
            self.note(role);
            return true;
        }
        if host.leaving.is_some() {
            return self.let_go(role);
        }
        let failure = match &host.phase {
            Phase::Failed(problem) => Some(problem.clone()),
            _ => None,
        };
        // The mistake may only be in how it talks to models, for example. So it can still hand over.
        let can_give_up =
            role == Role::Candidate && stage != Some(Stage::GoingBack) && host.has_worked;
        if can_give_up && let Some(problem) = failure {
            return self.give_up(problem);
        }
        let is_giving_up = role == Role::Active && is_undoing && failure.is_some();
        let stuck_after = match host.phase {
            Phase::Starting => limits.start,
            Phase::Ready if host.told.is_some() => limits.step,
            Phase::TakingOver => limits.step,
            // The answers only come from time to time.
            _ if host.works() || is_giving_up => limits.silence + PING_RARELY,
            _ => Duration::MAX,
        };
        let problem = if let Some(problem) = failure.filter(|_| !is_giving_up) {
            problem
        } else if !host.is_linked {
            if now <= host.quiet_until {
                return false;
            }
            match host.phase {
                Phase::Starting => "It didn't get going.".into(),
                _ => "It doesn't answer any more.".into(),
            }
        } else if host.asked.is_some_and(|asked| now > asked + limits.silence) {
            "It doesn't answer any more.".into()
        } else if now > host.active.saturating_add(stuck_after) {
            match &host.doing {
                Some(doing) => format!("It got stuck while {doing}."),
                None => "It got stuck.".into(),
            }
        } else {
            return false;
        };
        host.killed = Some(problem);
        let kill = Action::Kill(host.known.instance);
        self.actions.push(kill);
        true
    }

    /// Asks a host to end, if it can still hear that. If it takes too long, it's killed.
    fn let_go(&mut self, role: Role) -> bool {
        let (now, limit) = (self.now, self.limits.leave);
        let Some(host) = self.host_mut(role) else {
            return false;
        };
        if host.killed.is_some() || host.is_rumour {
            return false;
        }
        let since = *host.leaving.get_or_insert(now);
        // Without a connection, it may be on its way out already.
        let has_time = now <= since + limit && (host.is_linked || now <= host.quiet_until);
        if has_time && !host.is_fresh {
            self.tell(role, Order::End);
            return false;
        }
        host.killed = Some("It didn't end in time.".into());
        let kill = Action::Kill(host.known.instance);
        self.actions.push(kill);
        true
    }

    fn end(&mut self) -> bool {
        if self.let_go(Role::Active) || self.let_go(Role::Candidate) {
            return true;
        }
        let is_there = |host: &mut Host| host.leaving.is_none();
        let strangers = self.strangers.extract_if(.., is_there).collect::<Vec<_>>();
        for stranger in strangers {
            self.send_away(stranger);
        }
        let hosts = self.active.iter().chain(&self.candidate);
        if hosts.chain(&self.strangers).next().is_some() || self.has_ended {
            return false;
        }
        let Some(since) = self.alone else {
            // Maybe one works that hasn't connected yet. It would start the next supervisor.
            self.alone = Some(self.now);
            self.is_folder_taken = true;
            self.actions.push(Action::WaitForFolder);
            return false;
        };
        if !self.is_folder_taken || self.now > since + RUMOUR {
            self.has_ended = true;
            self.actions.push(Action::Exit);
        }
        false
    }

    /// The host that comes next, if the commands of the old one can go on there.
    fn heir(&self) -> Option<Heir> {
        let is_time = matches!(self.stage(), Some(Stage::Pausing | Stage::Leaving));
        let next = self.candidate.as_ref();
        let next = next.filter(|host| is_time && !self.is_ending && host.killed.is_none())?;
        Some(Heir {
            instance: next.known.instance,
            process: next.known.process?,
            pipe: next.known.takes_commands.clone()?,
        })
    }

    /// Says something once over each connection.
    fn tell(&mut self, role: Role, order: Order) {
        let now = self.now;
        let heir = match (role, &order) {
            (Role::Active, Order::Pause | Order::End) => self.heir(),
            _ => None,
        };
        if let Some(host) = self.host_mut(role)
            && host.is_linked
            && host.told.as_ref() != Some(&order)
        {
            // However long it has waited for this.
            host.active = now;
            host.told = Some(order.clone());
            let instance = host.known.instance;
            self.actions.push(Action::Tell {
                instance,
                order,
                heir,
            });
        }
    }

    /// Tells the host that works how the last changes have ended. But not that all is well with a version
    /// which is about to go: the agent that has brought it waits in the last one until it hears why.
    fn report(&mut self) {
        let change = self.state.change.as_ref();
        let undone = change.filter(|change| change.undoes.is_some());
        let undone = undone.map(|change| &change.from);
        for host in self.active.iter_mut().chain(&mut self.candidate) {
            if !host.is_linked || !host.works() {
                continue;
            }
            for outcome in &self.state.ended {
                let is_undone = outcome.problem.is_none() && undone == Some(&outcome.to);
                if !is_undone && !host.reported.contains(outcome) {
                    host.reported.push(outcome.clone());
                    let report = Action::Report(host.known.instance, outcome.clone());
                    self.actions.push(report);
                }
            }
        }
    }

    /// Says it to the host of the version that counts. But not if it's about to go: the one before it
    /// may not know what it would save from then on.
    fn trust(&mut self) {
        if self.is_undoing() {
            return;
        }
        let current = self.state.current.as_ref();
        if let Some(host) = &mut self.active
            && host.is_linked
            && !host.is_trusted
            && current == Some(&host.known.version)
        {
            host.is_trusted = true;
            self.actions.push(Action::Trust(host.known.instance));
        }
    }

    /// Without a change.
    fn work_alone(&mut self) -> bool {
        if self.active.is_none() {
            // If nothing works, another version is most welcome.
            return self.start_current() || self.take_request();
        }
        if self.go_on() {
            return self.take_request();
        }
        false
    }

    /// Lets the old host work, whether it's new or was asked to pause before. Returns whether it
    /// does.
    fn go_on(&mut self) -> bool {
        // Whoever was told to end can't take that back.
        let Some(host) = self.active.as_mut().filter(|it| it.leaving.is_none()) else {
            return false;
        };
        if host.is_ready() {
            self.tell(Role::Active, Order::TakeOver);
            return false;
        }
        if !host.is_linked || !host.works() {
            return false;
        }
        self.problem = None;
        self.refusals = 0;
        if host.phase == Phase::Serving && host.told != Some(Order::Pause) {
            return true;
        }
        // It answers with its phase. Until then, it might still say that it has paused.
        host.phase = Phase::Pausing;
        self.tell(Role::Active, Order::GoOn);
        false
    }

    fn take_request(&mut self) -> bool {
        if self.state.waiting.is_empty() {
            return false;
        }
        let Some(from) = self.state.current.clone() else {
            return false;
        };
        let request = self.state.waiting.remove(0);
        if request.to == from {
            self.state.remember(Outcome {
                id: request.id,
                from: from.clone(),
                to: from,
                problem: None,
                was_fine: false,
                has_worked: true,
                is_wanted: false,
                at: self.wall,
            });
            return true;
        }
        self.begin(request, from, None)
    }

    fn begin(&mut self, request: Request, from: Version, undoes: Option<String>) -> bool {
        self.state.change = Some(Change {
            request,
            from,
            stage: Stage::Checking,
            problem: None,
            is_wanted: false,
            tries: 0,
            has_worked: false,
            undoes,
        });
        self.enter(Stage::Checking)
    }

    /// The new version works, but it has to go all the same, for this reason. It counts until then, so
    /// nothing gets lost that runs in it: this is a change like any other one.
    fn change_back(&mut self, request: Request, reason: String) -> bool {
        let Some(Change { request: last, .. }) = self.state.change.take() else {
            return false;
        };
        self.state.remember(Outcome {
            id: last.id,
            from: request.to.clone(),
            to: last.to.clone(),
            problem: None,
            was_fine: false,
            has_worked: true,
            is_wanted: false,
            at: self.wall,
        });
        self.state.count_for_now(&last.to, self.wall);
        self.promote();
        self.begin(request, last.to, Some(reason))
    }

    /// The new host says that it can't do its work, for this reason.
    fn give_up(&mut self, problem: String) -> bool {
        let Some(change) = &self.state.change else {
            return false;
        };
        let (to, at_once) = (change.from.clone(), true);
        let id = self.new_id();
        self.change_back(Request { id, to, at_once }, problem)
    }

    /// The new host is the one that has the sessions, or gets them next.
    fn promote(&mut self) {
        self.active = self.candidate.take();
        self.note(Role::Active);
        self.note(Role::Candidate);
        self.failures.clear();
        self.all_failures.clear();
    }

    fn is_undoing(&self) -> bool {
        let change = self.state.change.as_ref();
        change.is_some_and(|change| change.undoes.is_some())
    }

    fn start_current(&mut self) -> bool {
        if self.adopt(Role::Active) {
            return true;
        }
        if self.now < self.not_before || self.is_folder_taken {
            return false;
        }
        let Some(version) = self.state.current.clone() else {
            return false;
        };
        self.start(Role::Active, version);
        true
    }

    fn start(&mut self, role: Role, version: Version) {
        let known = Known {
            instance: self.new_id(),
            version: version.clone(),
            process: None,
            takes_commands: None,
        };
        let patience = match role {
            Role::Active => self.limits.start,
            // The stage has a limit of its own.
            Role::Candidate => self.limits.check + self.limits.take_over,
        };
        self.actions.push(Action::Start {
            instance: known.instance,
            version,
            is_new: role == Role::Candidate,
        });
        let mut host = Host::new(known, self.now, patience);
        host.is_fresh = true;
        *self.host_mut(role) = Some(host);
        self.note(role);
    }

    /// Takes in a host that works, although the state doesn't know it. That only happens if the
    /// last state is lost.
    fn adopt(&mut self, role: Role) -> bool {
        let wanted = match (role, &self.state.change) {
            (Role::Candidate, Some(change)) => Some(change.request.to.clone()),
            _ => self.state.current.clone(),
        };
        let is_guess = self.is_guess && self.state.change.is_none();
        let is_there = |host: &mut Host| host.leaving.is_none();
        let strangers = self.strangers.extract_if(.., is_there).collect::<Vec<_>>();
        for mut host in strangers {
            let version = host.known.version.clone();
            let is_taken = self.host_mut(role).is_some();
            if is_taken || !host.works() || !(is_guess || wanted.as_ref() == Some(&version)) {
                self.send_away(host);
                continue;
            }
            self.is_folder_taken = false;
            self.is_guess = false;
            if wanted.as_ref() != Some(&version) {
                // What works counts more than a guess.
                self.state.before.retain(|before| *before != version);
                let guess = self.state.current.replace(version);
                self.state.before.splice(0..0, guess);
            }
            host.quiet_until = self.now + self.limits.silence;
            *self.host_mut(role) = Some(host);
            self.note(role);
        }
        self.host_mut(role).is_some()
    }
    // The stages of a change.

    /// Goes on to the next one.
    fn enter(&mut self, stage: Stage) -> bool {
        if let Some(change) = &mut self.state.change {
            change.stage = stage;
            change.has_worked |= stage == Stage::Probation;
        }
        self.since = self.now;
        self.check = Check::NotYet;
        true
    }

    /// Every failure leads back in the same way, whatever has failed.
    fn turn_back(&mut self, problem: String) {
        if let Some(change) = &mut self.state.change
            && change.stage != Stage::GoingBack
        {
            change.problem = Some(problem);
            self.enter(Stage::GoingBack);
        }
    }

    /// The same if nothing is wrong, but somebody wants it.
    fn undo(&mut self, reason: &str) {
        self.turn_back(reason.into());
        if let Some(change) = &mut self.state.change {
            change.is_wanted = change.problem.as_deref() == Some(reason);
        }
    }

    fn is_late(&self, limit: Duration) -> bool {
        self.now > self.since + limit
    }

    fn check(&mut self, to: Version) -> bool {
        let is_undoing = self.is_undoing();
        // The old version works on, and starts again if it crashes. Unless nobody wants it any more.
        if self.active.is_none() && !is_undoing && self.start_current() {
            return true;
        }
        self.go_on();
        if self.is_late(self.limits.check) {
            self.turn_back("It didn't get ready in time.".into());
            return true;
        }
        match self.check.clone() {
            Check::NotYet if is_undoing => {
                self.check = Check::Done(Ok(()));
                true
            }
            Check::NotYet => {
                self.check = Check::Running;
                self.actions.push(Action::Check(to));
                false
            }
            Check::Running => false,
            Check::Done(Err(problem)) => {
                self.turn_back(problem);
                true
            }
            Check::Done(Ok(())) => match &self.candidate {
                None => {
                    self.start(Role::Candidate, to);
                    true
                }
                Some(host) => host.is_ready() && self.enter(Stage::Pausing),
            },
        }
    }

    fn pause(&mut self) -> bool {
        let Some(candidate) = &self.candidate else {
            // It was gone when this supervisor came, so there's nothing to pause for yet.
            return self.enter(Stage::Checking);
        };
        if !candidate.is_ready() {
            return false;
        }
        let is_urgent = self.state.change.as_ref();
        let is_urgent = is_urgent.is_some_and(|change| change.request.at_once);
        // One that's only ready hasn't touched anything yet. But if it was just told to take over,
        // it's about to.
        let is_idle = |host: &Host| match host.phase {
            Phase::Ready => host.told.is_none(),
            // It can't do its work anyway.
            Phase::Failed(_) => true,
            _ => host.phase == Phase::Paused,
        };
        match &self.active {
            // It has crashed, and its commands are gone with it.
            None => self.replace(),
            Some(host) if is_idle(host) || is_urgent => self.enter(Stage::Leaving),
            Some(host) if host.works() => {
                self.tell(Role::Active, Order::Pause);
                false
            }
            Some(_) => false,
        }
    }

    /// The old host is gone, so it's the turn of the new one.
    fn replace(&mut self) -> bool {
        match self.is_undoing() {
            // This version counts again. If it has trouble now, that's like on any other day.
            true => self.finish(),
            false => self.enter(Stage::TakingOver),
        }
    }

    fn take_over(&mut self, to: Version) -> bool {
        let Some(host) = &self.candidate else {
            // It's gone, and nobody was there to see why.
            return self.start_over() || self.adopt(Role::Candidate) || self.try_again(to);
        };
        if host.works() {
            return self.enter(Stage::Probation);
        }
        if self.is_late(self.limits.take_over) {
            self.turn_back("It didn't take over in time.".into());
            return true;
        }
        if host.is_ready() {
            self.tell(Role::Candidate, Order::TakeOver);
        }
        false
    }

    /// If the old host works again, everything is as it was at the beginning. Either the last
    /// supervisor has gone back and couldn't save that, or the old host was started very late.
    fn start_over(&mut self) -> bool {
        let change = self.state.change.as_ref();
        let is_back = change.is_some_and(|change| {
            let mut hosts = self.strangers.iter().filter(|host| host.works());
            hosts.any(|host| host.leaving.is_none() && host.known.version == change.from)
        });
        is_back && (self.has_no_more_tries() || self.enter(Stage::Checking))
    }

    fn try_again(&mut self, to: Version) -> bool {
        if self.has_no_more_tries() {
            return true;
        }
        self.start(Role::Candidate, to);
        self.enter(Stage::TakingOver)
    }

    fn has_no_more_tries(&mut self) -> bool {
        let limit = self.limits.tries;
        let Some(change) = &mut self.state.change else {
            return true;
        };
        change.tries += 1;
        let is_over = change.tries >= limit;
        if is_over {
            self.turn_back("It was gone again and again, and nobody saw why.".into());
        }
        is_over
    }
    fn watch(&mut self) -> bool {
        let Some(host) = &self.candidate else {
            return self.enter(Stage::TakingOver);
        };
        if let (Some(change), Some(next)) = (&self.state.change, self.state.waiting.first()) {
            let last = change.from.clone();
            if next.to == last {
                let request = self.state.waiting.remove(0);
                return self.change_back(request, WANTED_BACK.into());
            }
            if self.state.before.contains(&next.to) {
                // That one still has to show that it works. So first back to the one that does.
                let (at_once, id) = (next.at_once, self.new_id());
                let request = Request {
                    id,
                    to: last,
                    at_once,
                };
                return self.change_back(request, WANTED_BACK.into());
            }
        }
        // Time alone isn't enough. If it hasn't been free since then, it may be stuck.
        let enough = Some(self.since + self.limits.probation);
        let is_fine = host.is_linked && host.free > enough;
        if is_fine && (host.is_proven || self.is_late(self.limits.proof)) {
            return self.finish();
        }
        false
    }

    fn finish(&mut self) -> bool {
        let Some(change) = self.state.change.take() else {
            return false;
        };
        self.state.remember(Outcome {
            id: change.request.id,
            from: change.from.clone(),
            to: change.request.to.clone(),
            problem: change.problem.clone(),
            was_fine: false,
            has_worked: change.has_worked,
            is_wanted: change.is_wanted,
            at: self.wall,
        });
        if change.problem.is_none() {
            let id = self.new_id();
            self.state.arrive(&change, self.wall, id);
            self.promote();
        } else if change.undoes.is_some() {
            // So the other version stays, and it counts like any other one.
            self.state.before.retain(|version| *version != change.from);
        }
        self.actions.push(Action::TidyUp);
        true
    }

    fn ping(&mut self) {
        let now = self.now;
        let pause = match self.state.change {
            Some(_) => PING_EVERY,
            None => PING_RARELY,
        };
        if self.last_ping.is_some_and(|last| now < last + pause) {
            return;
        }
        self.last_ping = Some(now);
        let hosts = self.active.iter_mut().chain(&mut self.candidate);
        for host in hosts.filter(|host| host.is_linked && host.killed.is_none()) {
            host.asked.get_or_insert(now);
            let number = now.as_millis() as u64;
            self.actions.push(Action::Ping(host.known.instance, number));
        }
    }
}
