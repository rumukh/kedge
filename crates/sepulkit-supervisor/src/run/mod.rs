//! Does what the [`Machine`] decides.
//!
//! There's one supervisor for each of Sepulkit's folders. Clients start it when there's no host, and
//! hosts start the next one if it dies. On a server, systemd does both.

use std::{
    collections::HashMap,
    env,
    ffi::OsStr,
    fs, io,
    path::PathBuf,
    process::{Command, ExitCode},
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_link::{
    client::{IN_USE, START_PROBLEM},
    pipe::Listener,
    place::Place,
};
use tokio::{
    runtime::Builder,
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot, watch,
    },
    task::spawn_blocking,
    time::sleep,
};
use uuid::Uuid;

use self::hosts::{Hosts, Variables};
use crate::{
    launch,
    machine::{Action, Found, Input, Limits, Machine},
    message::{self, BY_HOST, Order, ToClient, ToHost, ToSupervisor},
    platform,
    state::{self, Known, Process, Request, StateFile, Version, now},
    version::{Versions, program},
};

mod check;
#[cfg(windows)]
mod doorway;
mod hosts;
mod log;
mod server;
#[cfg(unix)]
pub mod service;
mod succession;

pub use check::CHECK;
pub(crate) use succession::end_stuck;

/// Tells a supervisor that systemd has started it, or the one before it.
pub const SERVICE: &str = "--service";

/// How long to wait until something happens. During a change, that's not long.
const SHORT: Duration = Duration::from_millis(50);
const LONG: Duration = Duration::from_secs(1);

/// How often to look whether another host has ended.
const LOOK_EVERY: Duration = Duration::from_millis(250);

const HELP: &str = "\
Starts Sepulkit's host, keeps it running, and changes it to other versions. Clients such as `sepulkit`
start it when they need it.

Usage: sepulkit-supervisor [OPTION]

Options:
  --check     only finds out whether this program can start
  --service   for systemd, see `sepulkit service`: hosts get the environment of the user's shell. It
              takes over if there's a supervisor already

Environment:
  SEPULKIT_FOLDER  where everything is kept, instead of the usual folder
  SEPULKIT_PIPE    the name of the pipe or socket for clients
  SEPULKIT_LOG     how much goes into the log, for example `debug`";

/// Only tests need other ones.
#[derive(Clone, Debug)]
pub struct Options {
    pub limits: Limits,
    /// How long a supervisor watches the one that has taken over from it.
    pub guard: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            guard: Duration::from_secs(10),
        }
    }
}

/// Why a supervisor runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reason {
    /// systemd has started it, or the one before it.
    is_service: bool,
    /// Another one wants it to take over.
    is_successor: bool,
    /// See [`BY_HOST`].
    is_by_host: bool,
}

#[derive(Debug, thiserror::Error)]
enum Problem {
    #[error("There's a supervisor for this folder already.")]
    InUse,
    #[error("{0}")]
    Other(String),
}

/// What the loop hears about.
pub(crate) enum Event {
    Input(Input),
    /// From a host. `number` is the one of the connection.
    Linked {
        number: u64,
        hello: ToSupervisor,
        to: UnboundedSender<ToHost>,
    },
    Said {
        number: u64,
        instance: Uuid,
        message: ToSupervisor,
    },
    Unlinked {
        number: u64,
        instance: Uuid,
    },
    Asked {
        question: ToSupervisor,
        answer: oneshot::Sender<ToClient>,
    },
    /// The supervisor of this version couldn't take over.
    Unfit(Version),
    /// A launcher couldn't get its place.
    NoLaunchers,
}

pub fn main() -> ExitCode {
    main_with(Options::default())
}

pub fn main_with(options: Options) -> ExitCode {
    let mut reason = Reason {
        is_service: false,
        is_successor: false,
        is_by_host: env::var_os(BY_HOST).is_some(),
    };
    for argument in env::args().skip(1) {
        match argument.as_str() {
            "--version" | "-V" => {
                println!("sepulkit-supervisor {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("{HELP}");
                return ExitCode::SUCCESS;
            }
            CHECK => return check::own(),
            #[cfg(unix)]
            service::DETACH => return service::detach(env::args().skip(2)),
            #[cfg(unix)]
            service::PRINT_ENVIRONMENT => {
                let mark = env::args().next_back().unwrap_or_default();
                let printed = service::print_environment(&mark);
                return printed.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS);
            }
            #[cfg(unix)]
            SERVICE => reason.is_service = true,
            succession::SUCCESSOR => reason.is_successor = true,
            other => {
                eprintln!("sepulkit-supervisor doesn't know \"{other}\".\n\n{HELP}");
                return ExitCode::from(2);
            }
        }
    }
    platform::no_error_dialogs();
    // So that it stays when the terminal of whoever has started it goes. It fails if that has
    // already happened.
    #[cfg(unix)]
    let _ = rustix::process::setsid();

    let mut runtime = Builder::new_multi_thread();
    let runtime = match runtime.worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Can't start threads: {error}.");
            return ExitCode::FAILURE;
        }
    };
    let (variables, about_them) = runtime.block_on(variables(reason));
    // The shell may say something else about where the host is. Then that's where clients look for it.
    let get = |wanted: &str| {
        let mut variables = variables.iter();
        let found = variables.find(|(name, _)| is_same_name(name, wanted));
        found.map(|(_, value)| value.clone())
    };
    let place = Place::from_variables(get).map_err(|error| error.to_string());
    let place = match place.and_then(|place| place.check().map(|()| place)) {
        Ok(place) => place,
        Err(problem) => {
            eprintln!("{problem}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = log::start(&place.logs(), reason.is_service) {
        eprintln!("Can't write a log: {error}");
    }
    if let Some(about_them) = about_them {
        tracing::info!("{about_them}");
    }
    let result = runtime.block_on(run(&place, &options, reason, variables));
    // Whatever is still running doesn't matter any more.
    runtime.shutdown_timeout(Duration::from_millis(500));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Problem::InUse) => {
            tracing::info!("there's another supervisor already");
            u8::try_from(IN_USE).map_or(ExitCode::FAILURE, ExitCode::from)
        }
        Err(Problem::Other(problem)) => {
            tracing::error!("the supervisor can't start: {problem}");
            eprintln!("{problem}");
            let _ = fs::write(place.logs().join(START_PROBLEM), problem);
            ExitCode::FAILURE
        }
    }
}

/// The environment for hosts, and maybe something about it for the log.
async fn variables(reason: Reason) -> (Variables, Option<String>) {
    #[cfg(unix)]
    if reason.is_service {
        // Otherwise systemd would think that it takes too long, because of a slow shell.
        service::tell("READY=1");
        let (variables, about_them) = service::variables(reason.is_successor).await;
        return (variables, Some(about_them));
    }
    let _ = reason;
    (env::vars_os().collect(), None)
}

/// Of a variable.
fn is_same_name(name: &OsStr, wanted: &str) -> bool {
    match cfg!(windows) {
        true => name.eq_ignore_ascii_case(wanted),
        false => name == wanted,
    }
}

async fn run(
    place: &Place,
    options: &Options,
    reason: Reason,
    variables: Variables,
) -> Result<(), Problem> {
    let variables = Arc::new(variables);
    let own = own_folder().map_err(|error| Problem::Other(error.to_string()))?;
    let own = Versions::of(&place.folder).at(&own);
    let process = std::process::id();
    tracing::info!(version = own.name, process, ?reason, "a supervisor starts");
    let mut unfit = Unfit::default();
    let mut must_ask = reason.is_service || reason.is_successor;
    loop {
        let lock = succession::enter(place, &own, must_ask).await?;
        // Then the last one didn't let go for this one. It has ended everything.
        let is_too_late = reason.is_successor && !must_go_on(place).await
            || reason.is_by_host && succession::has_ended_all(place).await;
        if is_too_late {
            tracing::info!("everything has just ended, so nobody needs this supervisor");
            return Err(Problem::InUse);
        }
        let why = (reason, variables.clone());
        let mut supervisor = Supervisor::new(place, options, &own, unfit, why).await?;
        let next = supervisor.run().await;
        unfit = std::mem::take(&mut supervisor.unfit);
        // Closes the pipe and the file.
        drop(supervisor);
        drop(lock);
        match next {
            Next::End => {
                tracing::info!("the supervisor has ended");
                return Ok(());
            }
            Next::Successor {
                process,
                version,
                answer,
            } => {
                let _ = answer.send(ToClient::Accepted);
                let watch = succession::watch(place, &process, options.guard);
                let is_fine = tokio::select! {
                    is_fine = watch => is_fine,
                    // It means everything, whoever has it now.
                    () = wanted_by_system() => {
                        tracing::info!("the system wants everything to end");
                        succession::stop(place, &process).await;
                        return Ok(());
                    }
                };
                if is_fine {
                    tracing::info!("this supervisor isn't needed any more");
                    #[cfg(unix)]
                    if reason.is_service {
                        service::tell(&format!("MAINPID={}", process.number));
                        // systemd has to know before it notices that this process is gone.
                        sleep(LONG).await;
                    }
                    return Ok(());
                }
                tracing::error!("the other supervisor doesn't work, so this one goes on");
                unfit.note(version, options.guard);
                must_ask = true;
            }
        }
    }
}

/// Versions whose supervisors haven't worked, how often that was, and when each gets its next chance.
/// Somebody may have killed it, so it wasn't the fault of the version. But each time, nobody looks
/// after the host for a moment.
#[derive(Default)]
struct Unfit(HashMap<Version, (u32, Instant)>);

impl Unfit {
    const LONGEST_PAUSE: Duration = Duration::from_secs(60 * 60);

    fn note(&mut self, version: Version, guard: Duration) {
        let (count, until) = self.0.entry(version).or_insert((0, Instant::now()));
        *count += 1;
        let pause = guard.saturating_mul(2_u32.saturating_pow(*count));
        *until = Instant::now() + pause.min(Self::LONGEST_PAUSE);
    }

    fn may_try(&self, version: &Version) -> bool {
        let unfit = self.0.get(version);
        unfit.is_none_or(|(_, until)| Instant::now() >= *until)
    }
}

/// Whether somebody was in charge when the last supervisor was gone. If so, it hasn't ended because
/// the user wanted that.
async fn must_go_on(place: &Place) -> bool {
    succession::last_process(place).await.is_some()
}

/// The folder with this program and the others of its version.
pub fn own_folder() -> io::Result<PathBuf> {
    let program = env::current_exe()?;
    #[cfg(windows)]
    if let Some(folder) = program.parent().and_then(doorway::version_folder) {
        return Ok(folder);
    }
    let program = fs::canonicalize(program)?;
    let folder = program.parent().unwrap_or(&program).to_owned();
    Ok(sepulkit_link::place::without_prefix(folder))
}

/// How the loop ends.
enum Next {
    End,
    Successor {
        process: Process,
        version: Version,
        answer: oneshot::Sender<ToClient>,
    },
}

struct Link {
    /// Of the connection. A host can have a new one before the end of the old one is known.
    number: u64,
    to: UnboundedSender<ToHost>,
}

/// Only counts the time in which this process could run. If it was asleep or had to wait for the
/// others, that's nobody's fault.
struct Clock {
    last: Instant,
    time: Duration,
}

impl Clock {
    fn tick(&mut self) -> Duration {
        let now = Instant::now();
        self.time += (now - self.last).min(LONG);
        self.last = now;
        self.time
    }
}

struct Supervisor {
    reason: Reason,
    versions: Versions,
    own: Version,
    process: Process,
    machine: Machine,
    file: StateFile,
    hosts: Hosts,
    links: HashMap<Uuid, Link>,
    clock: Clock,
    inbox: UnboundedReceiver<Event>,
    post: UnboundedSender<Event>,
    /// Sent when the state is saved.
    answers: Vec<(oneshot::Sender<ToClient>, ToClient)>,
    status: watch::Sender<server::Seen>,
    server: tokio::task::AbortHandle,
    /// Another supervisor that wants to take over.
    successor: Option<(Process, Version, oneshot::Sender<ToClient>)>,
    /// This one has started another one that should take over, and waits for it.
    succeeding: Option<tokio::task::AbortHandle>,
    unfit: Unfit,
    guard: Duration,
    has_to_tidy_up: bool,
    launchers: Launchers,
    has_ended: bool,
    shown_problem: Option<String>,
}

/// How far the launchers in `bin` are.
#[derive(Default)]
struct Launchers {
    /// They're the ones of this version, or somebody is just taking care of it.
    of: Option<Version>,
    /// Since they have been, and when the next try is.
    failures: u32,
    not_before: Option<Instant>,
}

impl Launchers {
    const FIRST_PAUSE: Duration = Duration::from_secs(10);

    /// Whether it's time to do something about it.
    fn need(&self, version: &Version) -> bool {
        let is_time = self.not_before.is_none_or(|time| Instant::now() >= time);
        self.of.as_ref() != Some(version) && is_time
    }

    fn fail(&mut self) {
        // One that's running stays as it is, and so does one that a virus scanner looks at.
        let pause = Self::FIRST_PAUSE * 2_u32.pow(self.failures.min(8));
        self.failures += 1;
        self.of = None;
        self.not_before = Some(Instant::now() + pause);
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.server.abort();
        // It has what it wanted, or it won't get that any more. From here on, others watch it.
        if let Some(succeeding) = &self.succeeding {
            succeeding.abort();
        }
    }
}

impl Supervisor {
    async fn new(
        place: &Place,
        options: &Options,
        own: &Version,
        unfit: Unfit,
        (reason, variables): (Reason, Arc<Variables>),
    ) -> Result<Self, Problem> {
        let versions = Versions::of(&place.folder);
        let path = versions.state();
        let no_state = |error: io::Error| {
            let path = path.display();
            Problem::Other(format!("Can't use {path}: {error}."))
        };
        fs::create_dir_all(path.parent().unwrap_or(&place.folder)).map_err(no_state)?;
        let (file, state) = StateFile::open(&path).map_err(no_state)?;
        let found = match state {
            Some(mut state) if state.current.is_some() => {
                // Somebody has started another build where it was built, just like the last time.
                let is_build = |version: &Version| version.folder.is_some();
                let is_replaced = state.current.as_ref().is_some_and(is_build)
                    && is_build(own)
                    && state.change.is_none();
                if is_replaced {
                    state.current = Some(own.clone());
                }
                Found::OnDisk(state)
            }
            _ => Found::Guessed(versions.guess(own)),
        };
        let pipe = message::pipe(&place.pipe);
        let listener = Listener::bind(&pipe).await.map_err(|error| {
            let pipe = pipe.display();
            Problem::Other(format!("Can't open {pipe}: {error}."))
        })?;
        let seed = Uuid::new_v4().as_u128();
        let limits = options.limits.clone();
        let mut machine = Machine::new(limits, found, seed, platform::lives);
        // The machine has to know what's on the disk. Otherwise nobody saves this, and windows read it there.
        versions.repair_order(machine.state_mut());
        let process = platform::this().map_err(|error| Problem::Other(error.to_string()))?;
        // From the last supervisor. Whatever it was, this one starts afresh.
        let shown_problem = fs::read_to_string(place.logs().join(START_PROBLEM)).ok();
        machine.state_mut().process = Some(process);
        machine.state_mut().supervisor = Some(own.clone());

        let (post, inbox) = unbounded_channel();
        #[cfg(unix)]
        let is_real = reason.is_service && service::is_real();
        #[cfg(windows)]
        let is_real = false;
        let mut hosts = Hosts::new(
            place.clone(),
            versions.clone(),
            variables,
            is_real,
            post.clone(),
        );
        let known = machine
            .state()
            .active
            .iter()
            .chain(&machine.state().candidate);
        for known in known {
            if let Some(process) = known.process {
                hosts.watch(known.instance, process, machine.may_end(known.instance));
            }
        }
        let (status, seen) = watch::channel((Instant::now(), status(&machine, process)));
        let server = tokio::spawn(server::serve(listener, post.clone(), seen));
        Ok(Self {
            reason,
            versions,
            own: own.clone(),
            process,
            machine,
            file,
            hosts,
            links: HashMap::new(),
            clock: Clock {
                last: Instant::now(),
                time: Duration::ZERO,
            },
            inbox,
            post,
            answers: Vec::new(),
            status,
            server: server.abort_handle(),
            successor: None,
            succeeding: None,
            unfit,
            guard: options.guard,
            has_to_tidy_up: true,
            launchers: Launchers::default(),
            has_ended: false,
            shown_problem,
        })
    }

    async fn run(&mut self) -> Next {
        let mut end = std::pin::pin!(wanted_by_system());
        let mut is_wanted = false;
        loop {
            self.advance();
            if self.has_ended {
                // So nobody thinks that this one has crashed.
                self.machine.state_mut().process = None;
                self.advance();
                return Next::End;
            }
            // If everything should end, there's nothing to take over.
            let is_time = self.machine.knows_all() && self.is_saved() && !self.machine.is_ending();
            if let Some((process, version, answer)) = self.successor.take_if(|_| is_time) {
                // From here on, the other one decides.
                self.machine.state_mut().supervisor = Some(version.clone());
                self.machine.state_mut().process = Some(process);
                self.advance();
                return Next::Successor {
                    process,
                    version,
                    answer,
                };
            }
            let pause = match self.machine.is_quiet() && self.is_saved() {
                true => LONG,
                false => SHORT,
            };
            tokio::select! {
                event = self.inbox.recv() => {
                    if let Some(event) = event {
                        self.handle(event);
                    }
                    while let Ok(event) = self.inbox.try_recv() {
                        self.handle(event);
                    }
                }
                () = &mut end, if !is_wanted => {
                    is_wanted = true;
                    tracing::info!("the system wants everything to end");
                    self.machine.handle(Input::End);
                }
                () = sleep(pause) => {}
            }
        }
    }

    fn is_saved(&self) -> bool {
        self.machine.saved() == Some(self.machine.state())
    }

    fn advance(&mut self) {
        let time = self.clock.tick();
        let file = &mut self.file;
        let actions = self.machine.advance(time, now(), |state| {
            file.save(state).map_err(|error| {
                tracing::error!(%error, "can't save the state");
                format!("{error}.")
            })
        });
        for action in actions {
            self.act(action);
        }
        self.show_problem();
        let status = status(&self.machine, self.process);
        self.status.send_replace((Instant::now(), status));
        // Whoever gets one can see what has come of it.
        for (answer, words) in self.answers.drain(..) {
            let _ = answer.send(words);
        }
        if self.machine.is_quiet() && self.is_saved() {
            self.tidy_up();
            self.put_launchers();
            self.succeed();
        }
    }

    /// For clients that wait for a host. They look for it here, and give up if there's one.
    fn show_problem(&mut self) {
        let problem = self.machine.lasting_problem();
        if problem == self.shown_problem.as_deref() {
            return;
        }
        let path = self.hosts.place.logs().join(START_PROBLEM);
        let _ = match problem {
            Some(problem) => fs::write(path, problem),
            None => fs::remove_file(path),
        };
        self.shown_problem = problem.map(Into::into);
    }

    fn tidy_up(&mut self) {
        if !self.has_to_tidy_up {
            return;
        }
        let surplus = self.versions.surplus(self.machine.state());
        if !surplus.is_empty() {
            // Nothing is deleted before that's on the disk.
            return self.machine.forget(&surplus);
        }
        self.has_to_tidy_up = false;
        let (versions, state) = (self.versions.clone(), self.machine.state().clone());
        let sepulkit = self.hosts.place.folder.clone();
        spawn_blocking(move || {
            launch::has_started(&sepulkit);
            // In the meantime, somebody may have wanted another one.
            let now = state::read(&versions.state()).ok().flatten();
            versions.tidy_up([Some(state), now].iter().flatten());
        });
    }

    /// The launchers should be from the version that counts, too. Its own supervisor takes care of
    /// that, unless it doesn't work.
    fn put_launchers(&mut self) {
        let Some(version) = self.machine.state().current.clone() else {
            return;
        };
        let is_ours = version == self.own || self.unfit.0.contains_key(&version);
        if !is_ours || !self.launchers.need(&version) {
            return;
        }
        self.launchers.of = Some(version.clone());
        let (versions, post) = (self.versions.clone(), self.post.clone());
        let place = self.hosts.place.clone();
        spawn_blocking(move || {
            if let Err(problem) = launch::update(&place.folder, &versions, &version) {
                tracing::warn!("a launcher stays as it is for now. {problem}");
                let _ = post.send(Event::NoLaunchers);
            }
            // One of them is what Windows starts.
            #[cfg(windows)]
            crate::autostart::repair(&place);
        });
    }

    /// The supervisor should be from the version that counts.
    fn succeed(&mut self) {
        let Some(version) = self.machine.state().current.clone() else {
            return;
        };
        if version == self.own || self.succeeding.is_some() || !self.unfit.may_try(&version) {
            return;
        }
        tracing::info!(version = version.name, "starting the next supervisor");
        let program = self.versions.program(&version, program::SUPERVISOR);
        let (place, post) = (self.hosts.place.clone(), self.post.clone());
        #[cfg(unix)]
        let service =
            (self.reason.is_service).then(|| service::successor(&program, &self.hosts.variables));
        let succeeding = tokio::spawn(async move {
            #[cfg(unix)]
            let end = match service {
                Some(service) => succession::start_detached(place, service).await,
                None => succession::start(place, Command::new(program)).await,
            };
            #[cfg(windows)]
            let end = succession::start(place, Command::new(program)).await;
            if let Err(problem) = end {
                tracing::error!("the next supervisor doesn't start: {problem}");
                let _ = post.send(Event::Unfit(version));
            }
        });
        self.succeeding = Some(succeeding.abort_handle());
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Input(input) => {
                match &input {
                    Input::Exited(instance, end) => {
                        tracing::info!(%instance, ?end, "a host has ended");
                        self.hosts.forget(*instance);
                    }
                    Input::NotStarted(instance, problem) => {
                        tracing::error!(%instance, "a host doesn't start: {problem}");
                        self.hosts.forget(*instance);
                    }
                    Input::Checked(version, Err(problem)) => {
                        tracing::warn!(version = version.name, "it isn't fit: {problem}");
                    }
                    _ => {}
                }
                self.machine.handle(input);
            }
            Event::Linked { number, hello, to } => self.link(number, hello, to),
            Event::Unlinked { number, instance } => {
                if self.is_current(number, instance) {
                    self.links.remove(&instance);
                    self.machine.handle(Input::Unlinked(instance));
                }
            }
            Event::Said {
                number,
                instance,
                message,
            } => {
                if self.is_current(number, instance) {
                    self.hear(instance, message);
                }
            }
            Event::Asked { question, answer } => self.answer(question, answer),
            Event::Unfit(version) => {
                self.unfit.note(version, self.guard);
                self.succeeding = None;
            }
            Event::NoLaunchers => self.launchers.fail(),
        }
    }

    fn is_current(&self, number: u64, instance: Uuid) -> bool {
        let link = self.links.get(&instance);
        link.is_some_and(|link| link.number == number)
    }

    fn link(&mut self, number: u64, hello: ToSupervisor, to: UnboundedSender<ToHost>) {
        let ToSupervisor::Hello {
            instance,
            folder,
            process,
            phase,
            is_proven,
            takes_commands,
        } = hello
        else {
            return;
        };
        tracing::info!(%instance, ?phase, folder = %folder.display(), "a host has connected");
        let is_service = self.reason.is_service;
        let _ = to.send(ToHost::Welcome { is_service });
        self.links.insert(instance, Link { number, to });
        let may_end = self.machine.may_end(instance);
        self.hosts.watch(instance, process, may_end);
        let known = Known {
            instance,
            version: self.versions.at(&folder),
            process: Some(process),
            takes_commands,
        };
        self.machine.handle(Input::Linked {
            known,
            phase,
            is_proven,
        });
    }

    fn hear(&mut self, instance: Uuid, message: ToSupervisor) {
        let input = match message {
            ToSupervisor::Now { phase } => {
                tracing::info!(%instance, ?phase, "a host goes on");
                Input::Now(instance, phase)
            }
            ToSupervisor::Pong {
                number,
                free,
                doing,
            } => Input::Pong {
                instance,
                number,
                free: Duration::from_millis(free),
                doing,
            },
            ToSupervisor::Proven => {
                tracing::info!(%instance, "the new version has proven itself");
                Input::Proven(instance)
            }
            ToSupervisor::Leaving => {
                tracing::info!(%instance, "the user wants the host to end");
                Input::Leaving(instance)
            }
            ToSupervisor::Change { request } => Input::Wanted(request),
            ToSupervisor::CallOff { id } => Input::CalledOff(id),
            other => {
                tracing::debug!(
                    ?other,
                    "a host has said something that isn't for a supervisor"
                );
                return;
            }
        };
        self.machine.handle(input);
    }

    fn answer(&mut self, question: ToSupervisor, answer: oneshot::Sender<ToClient>) {
        tracing::info!(?question, "somebody asks");
        let words = match question {
            ToSupervisor::Change { request } => {
                self.machine.handle(Input::Wanted(request));
                ToClient::Accepted
            }
            ToSupervisor::Back { id, to, at_once } => {
                let other = to.as_deref().map(Version::named);
                let other = other.filter(|it| self.versions.manifest(it).is_some());
                match (self.machine.go_back(id, to.as_deref(), at_once), other) {
                    (Ok(()), _) => ToClient::Accepted,
                    // It isn't one that has counted before this one. But it's there, so why not?
                    (Err(_), Some(to)) => {
                        let request = Request {
                            id,
                            to,
                            at_once,
                            is_way_back: true,
                        };
                        self.machine.handle(Input::Wanted(request));
                        ToClient::Accepted
                    }
                    (Err(problem), None) => ToClient::Refused { problem },
                }
            }
            ToSupervisor::WindowFailed {
                id,
                version,
                problem,
            } => {
                self.machine.handle(Input::WindowFailed {
                    id,
                    version,
                    problem,
                });
                ToClient::Accepted
            }
            ToSupervisor::CallOff { id } => {
                self.machine.handle(Input::CalledOff(id));
                ToClient::Accepted
            }
            ToSupervisor::Kept { version, copy } => {
                self.machine.keep(&version, &copy);
                ToClient::Accepted
            }
            ToSupervisor::Stop => {
                self.machine.handle(Input::End);
                ToClient::Accepted
            }
            ToSupervisor::Successor { process, version } => {
                self.successor = Some((process, version, answer));
                return;
            }
            _ => ToClient::Refused {
                problem: "Only a host can say that.".into(),
            },
        };
        self.answers.push((answer, words));
    }

    fn tell(&self, instance: Uuid, message: ToHost) {
        // If the connection is gone, it hears it over the next one.
        if let Some(link) = self.links.get(&instance) {
            let _ = link.to.send(message);
        }
    }

    fn act(&mut self, action: Action) {
        if !matches!(action, Action::Ping(..)) {
            tracing::info!("{action:?}");
        }
        match action {
            Action::Start {
                instance,
                version,
                is_new,
            } => self.hosts.start(instance, &version, is_new),
            Action::Kill(instance) => self.hosts.kill(instance),
            Action::Tell {
                instance,
                order,
                heir,
            } => {
                if order == Order::End {
                    self.hosts.may_end(instance);
                }
                self.tell(instance, ToHost::Do { order, heir });
            }
            Action::Ping(instance, number) => self.tell(instance, ToHost::Ping { number }),
            Action::Report(instance, outcome) => self.tell(instance, ToHost::Ended { outcome }),
            Action::Trust(instance) => self.tell(instance, ToHost::Trusted),
            Action::Check(version) => {
                let (versions, post) = (self.versions.clone(), self.post.clone());
                let current = self.machine.state().current.clone();
                tokio::spawn(async move {
                    let result = check::version(&versions, &version, current.as_ref()).await;
                    let _ = post.send(Event::Input(Input::Checked(version, result)));
                });
            }
            Action::WaitForFolder => {
                let (place, post) = (self.hosts.place.clone(), self.post.clone());
                tokio::spawn(async move {
                    while !succession::is_unused(&place).await {
                        sleep(LOOK_EVERY).await;
                    }
                    let _ = post.send(Event::Input(Input::FolderIsFree));
                });
            }
            Action::TidyUp => self.has_to_tidy_up = true,
            Action::Exit => {
                self.hosts.groups.end_all();
                self.has_ended = true;
            }
        }
    }
}

fn status(machine: &Machine, supervisor: Process) -> ToClient {
    ToClient::Status {
        state: Box::new(machine.saved().unwrap_or(machine.state()).clone()),
        supervisor,
        host: machine.host().cloned(),
        problem: machine.problem().map(Into::into),
        age: 0,
    }
}

#[cfg(unix)]
async fn wanted_by_system() {
    use tokio::signal::unix::{SignalKind, signal};
    let kinds = [SignalKind::terminate(), SignalKind::interrupt()];
    let mut signals = kinds.into_iter().filter_map(|kind| signal(kind).ok());
    match (signals.next(), signals.next()) {
        (Some(mut a), Some(mut b)) => {
            tokio::select! { _ = a.recv() => {}, _ = b.recv() => {} }
        }
        _ => std::future::pending().await,
    }
}

#[cfg(windows)]
async fn wanted_by_system() {
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_link::place::ABOUT_VERSION;

    use super::*;
    use crate::{
        state::{Outcome, State},
        version::Manifest,
    };

    /// A supervisor up to 0.7.0 always puts the version that ran last at the end. That's only right after a
    /// way back. When it hands over, everything else is already as the next one wants it.
    #[tokio::test]
    async fn an_order_from_an_older_supervisor_is_repaired_and_saved() {
        for is_way_back in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let place = Place::new(folder.path()).unwrap();
            let versions = Versions::of(&place.folder);
            let [first, second, third] = ["first", "second", "third"].map(Version::named);
            for (version, added) in [(&second, 1), (&third, 2)] {
                let manifest = Manifest {
                    number: "0.7.0".into(),
                    added,
                    ..Manifest::default()
                };
                let folder = versions.folder(version);
                fs::create_dir_all(&folder).unwrap();
                let manifest = serde_json::to_vec(&manifest).unwrap();
                fs::write(folder.join(ABOUT_VERSION), manifest).unwrap();
            }
            let (last, current) = match is_way_back {
                true => (third, second),
                false => (second, third),
            };
            let state = State {
                current: Some(current.clone()),
                before: vec![first.clone(), last.clone()],
                supervisor: Some(current.clone()),
                ended: vec![Outcome {
                    id: Uuid::new_v4(),
                    from: last.clone(),
                    to: current.clone(),
                    problem: None,
                    was_fine: false,
                    has_worked: true,
                    is_wanted: false,
                    at: 0,
                }],
                // It connects in a moment.
                active: Some(Known {
                    instance: Uuid::new_v4(),
                    version: current.clone(),
                    process: None,
                    takes_commands: None,
                }),
                process: Some(platform::this().unwrap()),
                ..State::default()
            };
            let (mut file, _) = StateFile::open(&versions.state()).unwrap();
            file.save(&state).unwrap();
            drop(file);

            let reason = Reason {
                is_service: false,
                is_successor: true,
                is_by_host: false,
            };
            let (options, why) = (Options::default(), (reason, Arc::default()));
            let supervisor = Supervisor::new(&place, &options, &current, Unfit::default(), why);
            supervisor.await.unwrap().advance();
            let saved = state::read(&versions.state()).unwrap().unwrap();
            let expected = match is_way_back {
                true => [first, last],
                false => [last, first],
            };
            assert_eq!(saved.before, expected);
        }
    }
}
