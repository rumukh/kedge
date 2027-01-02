//! Looks after what happens in a session.
//!
//! All of that runs on threads of its own, one step after the other, and nobody waits for it. There's one exception. When
//! a call is about to change something, whoever looks at the files has to let go of them first: on Windows, no folder can
//! be renamed while somebody else reads in it. So a look is stopped then, and the next one finds out what's missing.
//!
//! Whoever has a [`Watcher`] tells it what happens: turns, [calls](Watcher::call) and what ends in the background. At the
//! end of a turn, it wants to know what has [come of it](Watcher::finish).

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    time::{Duration, Instant, SystemTime},
};

use sepulkit_core::{
    agent::Work,
    id::{ExecutionId, PromptId},
    time::Timestamp,
    tool::{Background, ToolOutcome, Workplace},
};
use sepulkit_paths as paths;
use sepulkit_tools::{Hidden, checks::Run, file_at, paths_in};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    clock::Clock,
    git::{Checkout, Git, Problem, Stop},
    log::{self, Begun},
    look::{Look, Observer, Times, name_of},
    others::{Did, Neighbour, Others},
    report::Report,
    rules::{Blind, Check, Command, Difference, Edit, Place, Undone},
    span::{Span, Wanted},
    state::{File, Hash, LARGEST_TEXT},
    system,
    words::{self, Line},
};

/// So long a call waits at most until nobody looks at the files any more. Normally, that's a few milliseconds.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// After that, a look is given up. Right after a start of the computer, a very large project takes most of a minute.
const LONGEST_LOOK: Duration = Duration::from_secs(150);

/// If a look takes longer than this, the next one waits for so many times as long. So all of them together never take much.
const LONG_LOOK: Duration = Duration::from_secs(1);
const PAUSE: u32 = 10;

/// Runs something that blocks on another thread.
pub type Elsewhere = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// What a watcher needs.
pub struct Around {
    pub git: Git,
    pub elsewhere: Elsewhere,
    /// A file that only this one uses. After a crash, the next one goes on with it.
    pub log: PathBuf,
    /// What's in this folder is only for the agent, and has nothing to do with the project.
    pub scratch: PathBuf,
    pub others: Others,
    /// What mustn't be in there, and not in what this tells either, see [`Report::of`].
    pub hidden: Hidden,
    /// Hears what has come of a turn.
    pub tell: Arc<dyn Fn(Found) + Send + Sync>,
}

impl Around {
    fn place(&self) -> log::Place {
        log::Place {
            path: self.log.clone(),
            hidden: self.hidden.clone(),
        }
    }

    fn scratch(&self) -> Scratch {
        let name = self.scratch.clone();
        let real = paths::scratch(&name);
        Scratch { name, real }
    }
}

/// See [`Around::scratch`]. A path in there can begin with either of its names.
struct Scratch {
    name: PathBuf,
    real: Option<PathBuf>,
}

impl Scratch {
    fn has(&self, path: &Path) -> bool {
        let mut names = [Some(&self.name), self.real.as_ref()].into_iter().flatten();
        names.any(|name| paths::is_in(path, name))
    }
}
/// What has come of a turn.
#[derive(Clone, Debug)]
pub struct Found {
    pub turn: PromptId,
    /// If it's about several turns, the first one.
    pub from: Option<PromptId>,
    /// `None` if there's nothing to say.
    pub line: Option<Line>,
    /// A [`Report`] as JSON.
    pub report: Arc<str>,
}

/// What has come of everything since the last prompt, at any time.
#[derive(Clone, Debug)]
pub struct UntilNow {
    /// The first turn that it's about.
    pub from: PromptId,
    pub report: Report,
}

/// A turn that begins.
#[derive(Clone, Debug)]
pub struct Turn {
    pub id: PromptId,
    pub at: Timestamp,
    /// Where the session works.
    pub folder: PathBuf,
    /// It isn't about a project.
    pub is_chat: bool,
    /// It goes on with what the turn before it has begun, because somebody has steered the agent, or something in the
    /// background has woken it up.
    pub goes_on: bool,
}

/// What a session was doing when the last host ended.
#[derive(Clone, Debug, Default)]
pub struct Left {
    /// Whatever still runs in the background.
    pub alive: Vec<ExecutionId>,
    /// The turn that's still running.
    pub turn: Option<Turn>,
    /// This turn has ended, and nobody knows yet what has come of it.
    pub unsaid: Option<PromptId>,
    /// The last turn has failed, and maybe somebody goes on with it.
    pub may_go_on: bool,
}

/// Looks after one session. Cheap to clone.
#[derive(Clone)]
pub struct Watcher(Arc<Shared>);

struct Shared {
    around: Around,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// What's still to do, and whether the clock was set back in this turn until then.
    jobs: VecDeque<(Job, bool)>,
    clock: Clock,
    /// Whoever does the jobs has it. `None` as long as somebody does some.
    desk: Option<Box<Desk>>,
    /// Calls that run. Nobody looks at the files meanwhile.
    busy: BTreeSet<ExecutionId>,
    looking: Option<Looking>,
    /// The agent has done something since the last prompt.
    has_activity: bool,
    /// See [`Watcher::look_no_more`].
    looks_no_more: bool,
}

impl State {
    fn now(&mut self) -> Timestamp {
        self.clock.at(SystemTime::now().into())
    }

    fn add(&mut self, job: Job) {
        self.now();
        let was_set_back = self.clock.was_set_back();
        self.jobs.push_back((job, was_set_back));
    }
}

struct Looking {
    stop: Stop,
    until: Instant,
    /// Dropping these says that it's over.
    waiting: Vec<oneshot::Sender<()>>,
}

enum Job {
    Turn(Turn),
    /// If the shell runs it, its text says more about it.
    Begins {
        command: Command,
        is_shell: bool,
    },
    Ended(Ended),
    BackgroundEnded {
        call: ExecutionId,
        at: Timestamp,
        details: Value,
    },
    /// See [`Span::has_undone`].
    Undone {
        first: PromptId,
        edit: Box<Edit>,
        undone: Box<Undone>,
        path: PathBuf,
        project: PathBuf,
    },
    Finish(PromptId),
    Show {
        by: Option<ExecutionId>,
        answer: Box<dyn FnOnce(Option<UntilNow>) + Send>,
    },
    GoOn {
        left: Left,
        at: Timestamp,
    },
    /// Everything about this turn is saved with the session by now.
    Saved {
        turn: PromptId,
        may_go_on: bool,
    },
    Close {
        at: Timestamp,
        is_closed: mpsc::Sender<()>,
    },
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whoever asks later gets a later time. They may still come to the desk in another order.
    fn now(&self) -> Timestamp {
        self.state().now()
    }

    fn push(self: &Arc<Self>, job: Job) {
        self.push_with(self.state(), job);
    }

    fn push_with(self: &Arc<Self>, mut state: MutexGuard<State>, job: Job) {
        state.add(job);
        self.wake(state);
    }

    fn wake(self: &Arc<Self>, mut state: MutexGuard<State>) {
        // Otherwise, somebody is at it already.
        let Some(desk) = state.desk.take() else {
            return;
        };
        drop(state);
        let this = self.clone();
        (self.around.elsewhere)(Box::new(move || this.work(desk)));
    }

    /// Does everything there is, and looks at the files when there's nothing else.
    fn work(self: Arc<Self>, mut desk: Box<Desk>) {
        loop {
            let mut state = self.state();
            let job = state.jobs.pop_front();
            let may_look = state.busy.is_empty() && !state.looks_no_more;
            if job.is_none() && !(may_look && desk.wants_look()) {
                state.desk = Some(desk);
                return;
            }
            drop(state);
            let done = catch_unwind(AssertUnwindSafe(|| match job {
                Some((job, was_set_back)) => {
                    desk.check_clock(was_set_back);
                    desk.take(&self, job);
                }
                None => desk.look(&self, None),
            }));
            if done.is_err() {
                tracing::error!("looking after a turn has crashed");
                // Nobody waits for it, and the next turn begins with a new one.
                self.state().looking = None;
                *desk = Desk::new(self.around.others.join());
            }
        }
    }
}

impl Watcher {
    pub fn new(around: Around) -> Self {
        let desk = Desk::new(around.others.join());
        Self(Arc::new(Shared {
            around,
            state: Mutex::new(State {
                desk: Some(Box::new(desk)),
                ..State::default()
            }),
        }))
    }

    pub fn turn_begins(&self, turn: Turn) {
        let mut state = self.0.state();
        state.has_activity &= turn.goes_on;
        let goes_on = turn.goes_on;
        state.add(Job::Turn(turn));
        if !goes_on {
            // What it was before doesn't matter any more.
            state.clock = Clock::default();
        }
        self.0.wake(state);
    }

    /// The last host has ended, and this one goes on with the session.
    pub fn go_on(&self, left: Left) {
        let mut state = self.0.state();
        state.has_activity = left.turn.is_some();
        let at = state.now();
        self.0.push_with(state, Job::GoOn { left, at });
    }

    /// For a call that's about to run. `None` if it changes nothing. `by` is the name of the session, for others.
    pub fn call(&self, work: &Work, by: &str) -> Option<Call> {
        if work.read_only {
            return None;
        }
        let mut state = self.0.state();
        let now = state.now();
        state.busy.insert(work.call);
        state.has_activity = true;
        let (stop, has_let_go) = match &mut state.looking {
            Some(looking) => {
                let (sender, has_let_go) = oneshot::channel();
                looking.waiting.push(sender);
                (Some(looking.stop.clone()), Some(has_let_go))
            }
            None => (None, None),
        };
        drop(state);
        Some(Call {
            shared: self.0.clone(),
            stop,
            has_let_go,
            ended: Some(Ended {
                call: work.call,
                is_edit: paths_in(&work.tool, &work.arguments).is_some(),
                name: work.title.clone().into(),
                by: by.into(),
                begun: now,
                ended: now,
                before: BTreeMap::new(),
                after: BTreeMap::new(),
                outcome: None,
            }),
        })
    }

    /// Something has ended that a call has left in the background.
    pub fn background_ended(&self, call: ExecutionId, outcome: &ToolOutcome) {
        let mut state = self.0.state();
        let job = Job::BackgroundEnded {
            call,
            at: state.now(),
            details: outcome.details.clone(),
        };
        self.0.push_with(state, job);
    }

    /// Somebody has taken back what the agent had done in this file, or has put it back again. `first` is the first one of
    /// the turns that it was about, and `project` its top. `by` is the name of this session if the agent did that itself.
    pub fn has_undone(
        &self,
        undone: &Undone,
        first: PromptId,
        path: PathBuf,
        project: PathBuf,
        by: Option<&str>,
    ) {
        let mut state = self.0.state();
        let edit = Edit {
            name: undone.name.clone(),
            begun: undone.at,
            ended: state.now().max(undone.at),
            has_worked: true,
            before: undone.before.clone(),
            after: undone.after.clone(),
            difference: undone.difference.clone(),
            by: by.map(Into::into),
            ..Edit::default()
        };
        let job = Job::Undone {
            first,
            edit: Box::new(edit),
            undone: Box::new(undone.clone()),
            path,
            project,
        };
        self.0.push_with(state, job);
    }

    /// Whether the agent has done something since the last prompt.
    pub fn has_activity(&self) -> bool {
        self.0.state().has_activity
    }

    /// Finds out what has come of everything since the last prompt, and [tells](Around::tell) it. It looks at the files
    /// once more if that's necessary.
    pub fn finish(&self, turn: PromptId) {
        self.0.push(Job::Finish(turn));
    }

    /// The same at any time. The answer is `None` if nobody knows anything. `by` is the call that wants to know it, so
    /// nobody has to wait for its end.
    pub fn show(
        &self,
        by: Option<ExecutionId>,
        answer: impl FnOnce(Option<UntilNow>) + Send + 'static,
    ) {
        let answer = Box::new(answer);
        self.0.push(Job::Show { by, answer });
    }

    /// What was [found](Found) about this turn is saved with the session. If the turn `may_go_on`, there's still more to
    /// remember.
    pub fn is_saved(&self, turn: PromptId, may_go_on: bool) {
        self.0.push(Job::Saved { turn, may_go_on });
    }

    /// The host is about to end, and the next one looks at the files itself. So nobody does that here any more, and then
    /// nobody has to wait for it in [`Self::close`].
    pub fn look_no_more(&self) {
        let mut state = self.0.state();
        state.looks_no_more = true;
        if let Some(looking) = &state.looking {
            looking.stop.stop();
        }
    }

    /// The host ends in an orderly way, and the next one goes on with everything. Blocks for a moment.
    pub fn close(&self) {
        self.look_no_more();
        let (sender, is_closed) = mpsc::channel();
        let mut state = self.0.state();
        let at = state.now();
        let is_over = Job::Close {
            at,
            is_closed: sender,
        };
        self.0.push_with(state, is_over);
        // If it takes longer, that's as good as a crash.
        let _ = is_closed.recv_timeout(LONGEST_WAIT);
    }

    /// For tests: nobody does anything at the moment.
    #[doc(hidden)]
    pub fn is_idle(&self) -> bool {
        let state = self.0.state();
        state.desk.is_some() && state.jobs.is_empty()
    }

    /// When [`Watcher::on_time`] has something to do.
    pub fn next_time(&self) -> Option<Instant> {
        self.0.state().looking.as_ref().map(|looking| looking.until)
    }

    /// Gives up a look that takes too long.
    pub fn on_time(&self) {
        let mut state = self.0.state();
        let is_late = |looking: &&mut Looking| looking.until <= Instant::now();
        if let Some(looking) = state.looking.as_mut().filter(is_late) {
            looking.until += LONGEST_LOOK;
            let stop = looking.stop.clone();
            drop(state);
            (self.0.around.elsewhere)(Box::new(move || stop.stop()));
        }
    }
}

/// A call while it runs. Dropping it says that nobody knows what has come of it.
pub struct Call {
    shared: Arc<Shared>,
    stop: Option<Stop>,
    has_let_go: Option<oneshot::Receiver<()>>,
    /// `None` after its end.
    ended: Option<Ended>,
}

/// Everything about a call that's over.
struct Ended {
    call: ExecutionId,
    /// It's `edit` or `write`. Those say themselves what they have done.
    is_edit: bool,
    /// What to call it, if that's all that's known about it.
    name: Box<str>,
    by: Box<str>,
    begun: Timestamp,
    ended: Timestamp,
    /// The files that an edit is about, as they were before it. What's missing there is new, or too large.
    before: BTreeMap<PathBuf, Known>,
    /// The same after it.
    after: BTreeMap<PathBuf, Known>,
    /// What it says about itself, and what goes on in the background. `None` if nobody knows it.
    outcome: Option<(Value, Option<Background>)>,
}

/// What somebody has seen of a file right before an edit, or right after it. The next command may change it at once, and then
/// nobody could say any more what each of them has done.
struct Known {
    times: Times,
    file: File,
}

impl Known {
    fn of(path: &Path) -> Option<Self> {
        let times = system::times(path);
        let about = fs::metadata(path).ok()?;
        let is_small = about.is_file() && about.len() <= LARGEST_TEXT as u64;
        let bytes = is_small.then(|| fs::read(path).ok()).flatten();
        let file = bytes.map(|bytes| File::on_disk(&bytes)).unwrap_or_default();
        Some(Self { times, file })
    }

    fn all(paths: impl Iterator<Item = PathBuf>) -> BTreeMap<PathBuf, Self> {
        let known = paths.filter_map(|path| Self::of(&path).map(|known| (path, known)));
        known.collect()
    }

    /// The files that a call is about, before it begins.
    fn before(work: &Work, place: &Workplace) -> BTreeMap<PathBuf, Self> {
        let paths = paths_in(&work.tool, &work.arguments).unwrap_or_default();
        Self::all(paths.iter().filter_map(|path| file_at(path, place)))
    }
}

impl Call {
    /// Waits until nobody looks at the files any more. After that, it has begun.
    pub async fn begins(&mut self, work: &Arc<Work>, place: &Workplace) {
        let (sender, is_ready) = oneshot::channel();
        let (stop, has_let_go) = (self.stop.take(), self.has_let_go.take());
        let (theirs, place) = (work.clone(), place.clone());
        (self.shared.around.elsewhere)(Box::new(move || {
            if let Some(stop) = stop {
                stop.stop();
            }
            let _ = sender.send(Known::before(&theirs, &place));
        }));
        let ready = async {
            if let Some(has_let_go) = has_let_go {
                // It's gone as soon as nobody looks any more.
                let _ = has_let_go.await;
            }
            is_ready.await
        };
        let ready = tokio::time::timeout(LONGEST_WAIT, ready).await;
        if ready.is_err() {
            tracing::warn!("a call didn't wait any longer for whoever looks at the files");
        }
        let before = ready.ok().and_then(Result::ok).unwrap_or_default();
        let Some(ended) = &mut self.ended else { return };
        ended.begun = self.shared.now();
        ended.before = before;
        let shell = work.arguments["command"].as_str();
        let shell = shell.filter(|_| work.tool == "shell");
        let text = match shell {
            Some(text) => text.into(),
            None if ended.is_edit => Box::default(),
            // A file that's gone may be named in there.
            None => work.arguments.to_string().into(),
        };
        let command = Command {
            text,
            ..ended.as_command()
        };
        self.shared.push(Job::Begins {
            command,
            is_shell: shell.is_some(),
        });
    }

    /// Nobody should tell the agent about it before this is done.
    pub async fn ends(mut self, outcome: &ToolOutcome) {
        let details = outcome.details.clone();
        if let Some(ended) = &mut self.ended {
            ended.ended = self.shared.now();
            let changed = changed_in(&details).into_iter().map(|file| file.path);
            let paths: Vec<PathBuf> = changed.filter(|_| ended.is_edit).collect();
            if !paths.is_empty() {
                let (sender, files) = oneshot::channel();
                let read = move || _ = sender.send(Known::all(paths.into_iter()));
                (self.shared.around.elsewhere)(Box::new(read));
                let files = tokio::time::timeout(LONGEST_WAIT, files).await;
                ended.after = files.ok().and_then(Result::ok).unwrap_or_default();
            }
        }
        self.is_over(Some((details, outcome.background)));
    }

    fn is_over(&mut self, outcome: Option<(Value, Option<Background>)>) {
        let Some(mut ended) = self.ended.take() else {
            return;
        };
        let mut state = self.shared.state();
        if outcome.is_none() {
            ended.ended = state.now();
        }
        ended.outcome = outcome;
        state.busy.remove(&ended.call);
        self.shared.push_with(state, Job::Ended(ended));
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.is_over(None);
    }
}

impl Ended {
    /// As long as that's all that's known.
    fn as_command(&self) -> Command {
        Command {
            name: self.name.clone(),
            begun: self.begun,
            call: Some(self.call.to_string().into()),
            by: Some(self.by.clone()),
            ..Command::default()
        }
    }
}

/// Everything that one thread at a time needs.
struct Desk {
    /// Since the last prompt. `None` before the first one.
    span: Option<Span>,
    neighbour: Neighbour,
    /// Something may have changed since the last look.
    has_news: bool,
    /// The next look shouldn't wait, because a check has ended, or because nobody has looked in this turn.
    is_urgent: bool,
    not_before: Instant,
}

impl Desk {
    fn new(neighbour: Neighbour) -> Self {
        Self {
            span: None,
            neighbour,
            has_news: false,
            is_urgent: false,
            not_before: Instant::now(),
        }
    }

    fn wants_look(&self) -> bool {
        let is_time = || self.is_urgent || Instant::now() >= self.not_before;
        self.has_news && self.span.is_some() && is_time()
    }

    fn take(&mut self, shared: &Shared, job: Job) {
        match job {
            Job::Turn(turn) => self.begin(shared, turn, false),
            Job::Begins { command, is_shell } => self.command(match is_shell {
                true => Command {
                    begun: command.begun,
                    call: command.call,
                    by: command.by,
                    ..Command::of_shell(&command.text)
                },
                false => command,
            }),
            Job::Ended(ended) => self.end(shared, &ended),
            Job::BackgroundEnded { call, at, details } => {
                self.end_background(shared, call, at, &details);
            }
            Job::Undone {
                first,
                mut edit,
                mut undone,
                path,
                project,
            } => {
                // Nobody looks because of that. Between two turns, the first look of the next one has to find it.
                self.neighbour.tell(&project, Did::Edit((*edit).clone()));
                let Some(span) = &mut self.span else { return };
                edit.name = name_of(&path, span.begun.base());
                undone.name.clone_from(&edit.name);
                span.has_undone(first, *edit, *undone);
            }
            Job::Finish(turn) => self.finish(shared, turn),
            Job::Show { by, answer } => {
                self.look(shared, by);
                answer(self.span.as_ref().map(|span| UntilNow {
                    from: span.begun.turn,
                    report: Report::of(span, &shared.around.hidden),
                }));
            }
            Job::GoOn { left, at } => self.go_on(shared, left, at),
            Job::Saved { turn, may_go_on } => {
                let is_over = |span: &&mut Span| span.last == turn && span.running().is_empty();
                if let Some(span) = self.span.as_mut().filter(is_over)
                    && !may_go_on
                {
                    span.forget();
                }
            }
            Job::Close { at, is_closed } => {
                if let Some(span) = self.span.take() {
                    span.close(at);
                }
                let _ = is_closed.send(());
            }
        }
    }

    fn check_clock(&mut self, was_set_back: bool) {
        if let Some(span) = self.span.as_mut().filter(|_| was_set_back) {
            span.clock_was_set_back();
        }
    }

    /// `came_late`: see [`Begun`].
    fn begin(&mut self, shared: &Shared, turn: Turn, came_late: bool) {
        if let Some(span) = self.span.as_mut().filter(|_| turn.goes_on) {
            span.goes_on(turn.id);
            self.has_news = true;
            return;
        }
        let folder = paths::real(&turn.folder).unwrap_or(turn.folder);
        let checkout = Checkout::of(&folder, shared.around.git.clone(), Stop::default());
        let (top, blind) = match &checkout {
            Ok(checkout) => (Some(checkout.top().to_owned()), Blind::default()),
            Err(Blind::NoRepository) if turn.is_chat => (None, Blind::Chat),
            Err(why) => (None, *why),
        };
        let begun = Begun {
            turn: turn.id,
            at: turn.at,
            folder,
            top,
            blind,
            after_gap: false,
            came_late,
            copies_keep_time: cfg!(windows),
        };
        self.neighbour.forget();
        let log = shared.around.place();
        self.span = Some(match self.span.take() {
            Some(before) => before.next(begun, Some(&log)),
            None => Span::new(begun, Observer::default(), Vec::new(), Some(&log)),
        });
        (self.has_news, self.is_urgent) = (true, true);
    }

    fn go_on(&mut self, shared: &Shared, left: Left, at: Timestamp) {
        let log = shared.around.place();
        let alive: BTreeSet<String> = left.alive.iter().map(ToString::to_string).collect();
        if log.path.exists() {
            self.span = Span::restore(&log, &|call| alive.contains(call), at);
            if self.span.is_none() {
                log::remove(&log.path);
            }
        }
        if let Some(turn) = left.turn {
            let id = turn.id;
            if self.span.is_none() {
                self.begin(shared, turn, true);
            }
            self.span.iter_mut().for_each(|span| span.last = id);
            (self.has_news, self.is_urgent) = (true, true);
            return;
        }
        if let Some(turn) = left.unsaid {
            // Nobody has looked at its end, and by now, others may have changed something.
            self.say(shared, turn);
        } else if let Some(span) = &mut self.span
            && span.running().is_empty()
            && !left.may_go_on
        {
            span.forget();
        }
    }

    fn tell_others(&self, did: Did) {
        if let Some(span) = &self.span {
            self.neighbour.tell(span.begun.base(), did);
        }
    }

    fn hear_others(&mut self) {
        let Some(span) = &mut self.span else { return };
        let (mut edits, mut commands) = (Vec::new(), Vec::new());
        for did in self.neighbour.news(span.begun.base(), span.begun.at) {
            match did {
                Did::Edit(edit) => edits.push(edit),
                Did::Command(command) => commands.push(command),
            }
        }
        if !edits.is_empty() || !commands.is_empty() {
            span.others(edits, commands);
        }
    }

    /// It begins, or it has ended.
    fn command(&mut self, command: Command) {
        self.tell_others(Did::Command(command.clone()));
        self.is_urgent |= !command.checks.is_empty();
        if let Some(span) = &mut self.span {
            span.command(command);
        }
    }

    fn end(&mut self, shared: &Shared, ended: &Ended) {
        let Some(span) = &mut self.span else { return };
        let scratch = shared.around.scratch();
        self.has_news = true;
        let call = ended.call.to_string();
        let known = span.find_command(&call).cloned();
        let mut command = known.unwrap_or_else(|| ended.as_command());
        command.ended = Some(ended.ended);
        if let (true, Some((details, _))) = (ended.is_edit, &ended.outcome) {
            let edits = edits_of(details, ended, span.begun.base(), &scratch);
            span.edits(&call, edits.clone());
            // For others, it isn't a command any more either.
            command.changes_nothing = true;
            command.begun = ended.ended;
            self.tell_others(Did::Command(command));
            let edits = edits.into_iter().filter(|edit| edit.has_worked);
            edits.for_each(|edit| self.tell_others(Did::Edit(edit)));
            return;
        }
        if let Some((details, background)) = &ended.outcome {
            say_more(&mut command, details, &span.begun, &scratch);
            command.goes_on = background.is_some();
            command.ended = command.ended.filter(|_| background.is_none());
            if *background == Some(Background::Server) {
                // Nobody waits for its end.
                command.unfinished.clear();
            }
        }
        self.command(command);
    }

    fn end_background(
        &mut self,
        shared: &Shared,
        call: ExecutionId,
        at: Timestamp,
        details: &Value,
    ) {
        let Some(span) = &self.span else { return };
        let Some(command) = span.find_command(&call.to_string()) else {
            return;
        };
        let mut command = command.clone();
        command.ended = Some(at);
        say_more(&mut command, details, &span.begun, &shared.around.scratch());
        self.has_news = true;
        self.command(command);
    }

    fn finish(&mut self, shared: &Shared, turn: PromptId) {
        // Also if the agent has done nothing since the last one, because others may have.
        self.look(shared, None);
        self.say(shared, turn);
    }

    /// See [`Found`].
    fn say(&mut self, shared: &Shared, turn: PromptId) {
        let hidden = &shared.around.hidden;
        let report = self.span.as_ref().map(|span| Report::of(span, hidden));
        let report = report.unwrap_or_default();
        if let Some(span) = &mut self.span {
            span.is_reported(&report.evidence);
        }
        let first = self.span.as_ref().map(|span| span.begun.turn);
        (shared.around.tell)(Found {
            turn,
            from: first.filter(|first| *first != turn),
            line: words::line(&report.evidence),
            report: serde_json::to_string(&report).unwrap_or_default().into(),
        });
    }

    /// Looks at the files, unless a call runs that could change them. `by` doesn't count, because it waits for this.
    fn look(&mut self, shared: &Shared, by: Option<ExecutionId>) {
        self.hear_others();
        let Some(span) = &mut self.span else { return };
        let (stop, start) = (Stop::default(), Instant::now());
        let begun = {
            let mut state = shared.state();
            if state.looks_no_more || state.busy.iter().any(|call| Some(*call) != by) {
                return;
            }
            state.looking = Some(Looking {
                stop: stop.clone(),
                until: start + LONGEST_LOOK,
                waiting: Vec::new(),
            });
            state.now()
        };
        let git = shared.around.git.clone();
        let looked = system::quietly(|| look(span, git, stop));
        let (ended, was_set_back) = {
            let mut state = shared.state();
            // Whoever waits for this can go on now. The rest has nothing to do with the files.
            state.looking = None;
            (state.now(), state.clock.was_set_back())
        };
        if was_set_back {
            span.clock_was_set_back();
        }
        match looked {
            Ok(Ok((look, observer))) => {
                let times = Look {
                    begun,
                    ended,
                    ..look
                };
                span.look(times, observer);
            }
            Ok(Err(Blind::NoRepository)) if span.begun.blind == Blind::Chat => {}
            Ok(Err(why)) => _ = span.is_blind(why),
            // There's still something to find out.
            Err(Problem::Stopped) => return,
            Err(Problem::Failed(problem)) => {
                if span.is_blind(Blind::Failed) {
                    tracing::warn!(problem, "couldn't look at what has changed");
                }
            }
        }
        (self.has_news, self.is_urgent) = (false, false);
        let took = start.elapsed();
        if took > LONG_LOOK {
            self.not_before = Instant::now() + took * PAUSE;
        }
    }
}

/// The error is why nobody can look.
type Looked = Result<(Look, Observer), Blind>;

fn look(span: &mut Span, git: Git, stop: Stop) -> Result<Looked, Problem> {
    let mut checkout = match Checkout::of(&span.begun.folder, git, stop) {
        Ok(checkout) => checkout,
        Err(why) => return Ok(Err(why)),
    };
    match &span.begun.top {
        None => span.found(checkout.top().to_owned()),
        Some(top) if top == checkout.top() => {}
        Some(_) => return Err(Problem::Failed("it's another project by now".into())),
    }
    let Wanted { edited, since } = span.wanted();
    let mut observer = span.observer.clone();
    let look = observer.look(&mut checkout, &edited, since)?;
    Ok(Ok((look, observer)))
}

/// What the tools say about a file that they have changed.
#[derive(Deserialize)]
struct Changed {
    path: PathBuf,
    #[serde(default)]
    diff: Option<Box<str>>,
    #[serde(default)]
    added: Option<u64>,
    #[serde(default)]
    removed: Option<u64>,
    #[serde(default)]
    before: Option<Hash>,
    after: Hash,
}

/// If there's only one, it isn't in a list.
fn changed_in(details: &Value) -> Vec<Changed> {
    let files = match &details["files"] {
        Value::Array(files) => files.iter().collect(),
        _ => vec![details],
    };
    let files = files.into_iter();
    files
        .filter_map(|file| Changed::deserialize(file).ok())
        .collect()
}

/// With the text, if that's what somebody has seen.
fn file_with(hash: Hash, known: Option<&Known>) -> File {
    let known = known.map(|known| &known.file);
    match known.filter(|file| file.hash.as_ref() == Some(&hash)) {
        Some(file) => file.clone(),
        None => File::with_hash(hash),
    }
}

fn edits_of(details: &Value, ended: &Ended, base: &Path, scratch: &Scratch) -> Vec<Edit> {
    let files = changed_in(details).into_iter();
    let failed = details["failed"].as_array().into_iter().flatten();
    let failed = failed.filter_map(Value::as_str).map(Path::new);
    let is_in_project = |path: &Path| !scratch.has(path);
    let edit = |path: &Path| Edit {
        name: name_of(path, base),
        begun: ended.begun,
        ended: ended.ended,
        by: Some(ended.by.clone()),
        ..Edit::default()
    };
    let worked = files.filter(|file| is_in_project(&file.path)).map(|file| {
        let counts = file.added.zip(file.removed);
        let (before, after) = (ended.before.get(&file.path), ended.after.get(&file.path));
        Edit {
            has_worked: true,
            found_at: before.and_then(|known| known.times.changed),
            found_born: before.and_then(|known| known.times.born),
            before: file.before.map(|hash| file_with(hash, before)),
            after: Some(file_with(file.after, after)),
            difference: counts.map(|(added, removed)| Difference {
                added,
                removed,
                text: file.diff,
            }),
            ..edit(&file.path)
        }
    });
    let failed = failed.filter(|path| is_in_project(path)).map(edit);
    worked.chain(failed).collect()
}

/// What's known about a command after its end.
fn say_more(command: &mut Command, details: &Value, begun: &Begun, scratch: &Scratch) {
    let runs = Vec::<Run>::deserialize(&details["checks"]).unwrap_or_default();
    let checks = runs.into_iter().map(|run| Check {
        name: run.name.into(),
        is_test: run.is_test,
        place: place_of(run.folder.as_deref(), begun),
        begun: run.begun,
        ended: run.ended,
        code: run.code,
        was_stopped: run.was_stopped,
        tests: run.tests,
        call: command.call.clone(),
    });
    command.checks = checks.collect();
    command.has_gaps = details["missed_programs"] == true;
    let folder = details["folder"].as_str();
    let folder = folder.filter(|folder| {
        let is_in_project = || place_of(Some(folder), begun) != Place::Elsewhere;
        let is_known = || scratch.has(folder.as_ref()) || is_in_project();
        !command.changes_nothing && begun.top.is_some() && !is_known()
    });
    command.elsewhere = folder.map(Into::into);
}

fn place_of(folder: Option<&str>, begun: &Begun) -> Place {
    let Some(folder) = folder.map(Path::new) else {
        return Place::Here;
    };
    let folder = paths::real(folder).unwrap_or_else(|_| folder.into());
    if folder == begun.folder {
        return Place::Here;
    }
    // Another checkout can be inside of this one.
    let is_same = match &begun.top {
        Some(top) => paths::checkout(&folder) == Some(top),
        None => folder.starts_with(&begun.folder),
    };
    if !is_same {
        return Place::Elsewhere;
    }
    let base = match folder.starts_with(&begun.folder) {
        true => &begun.folder,
        false => begun.base(),
    };
    Place::In(match folder == *base {
        true => folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        false => name_of(&folder, base),
    })
}
