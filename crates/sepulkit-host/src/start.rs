//! How the host starts and ends.

use std::{
    fs, io,
    path::Path,
    process::ExitCode,
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

use sepulkit_import::AGENT_SESSION;
use sepulkit_link::{
    AGENT_MARK, CALL_MARK, WORK_MARK, ZONE_MARK,
    client::{IN_USE, START_PROBLEM},
    memory,
    pipe::{self, Listener},
    place::Place,
};
use sepulkit_store::{Store, StoreError, Swept};
use sepulkit_supervisor::{
    link::{self, Link},
    message::{self, CANT_RUN_HERE, Heir, INSTANCE, NEW, Order, Phase, ToHost, VERSION_FOLDER},
    run::own_folder,
    version::Versions,
};
use sepulkit_tools::{Hidden, Ongoing};
use tokio::{
    runtime::{Builder, Handle, Runtime},
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
    time::{interval, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    Parts, automations,
    choices::Choices,
    connection::{self, Who},
    devices::Devices,
    handover::{self, Handover},
    heir,
    host::{Found, Host},
    imports, keys,
    log::Log,
    network,
    session::Job,
    settings::{Remembered, Settings},
    websocket,
};

/// How long a new host waits for one that's about to end.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How long everything may take to stop, from the moment when the host has to end. That includes what
/// [moves](heir::give) to the next host. Sessions give up a little earlier, and the supervisor later.
const LONGEST_END: Duration = Duration::from_secs(31);

/// How long it may take until nobody is in the middle of something in which a program can't end, such as starting another
/// one on a busy computer. As long as somebody waits for that, everybody still has this host.
const LONGEST_STEP: Duration = Duration::from_secs(10);

/// If this can't be written, the disk is full or nobody may write there, and no host would work. In
/// bytes.
const LEAST_ROOM: usize = 1024 * 1024;

/// Right after the start, everything else needs the disk.
const FIRST_SWEEP: Duration = Duration::from_secs(600);

/// How often to look for files of agents that nobody needs any more.
const CLEAN: Duration = Duration::from_secs(300);

/// Why a host doesn't run.
#[derive(Debug, thiserror::Error)]
enum Problem {
    #[error("Another Sepulkit host is already using this folder.")]
    InUse,
    /// Any other version would have the same.
    #[error("{0}")]
    Here(String),
    #[error("{0}")]
    Other(String),
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::InUse => Self::InUse,
            error => Self::Other(error.to_string()),
        }
    }
}

const HELP: &str = "\
The background part of Sepulkit. `sepulkit-supervisor` starts it when somebody needs it.

Usage: sepulkit-host

Environment:
  SEPULKIT_FOLDER  where everything is kept, instead of the usual folder
  SEPULKIT_PIPE    the name of the pipe or socket for clients
  SEPULKIT_LOG     how much goes into the log, for example `debug`
  SEPULKIT_COPILOT_RUNTIME
                a `copilot-runtime` to use, instead of downloading the official one";

/// The whole program with these parts.
pub fn main_with(parts: impl FnOnce(&Place, &Store, &Hidden) -> Result<Parts, String>) -> ExitCode {
    main_with_check(|_| Ok(()), parts)
}

/// `check` finds out whether a new version works here, before anything depends on it. It mustn't
/// touch what the last host still uses. The error is for the user.
///
/// Whatever a tool of `parts` returns, what's hidden mustn't be in there.
pub fn main_with_check(
    check: impl FnOnce(&Place) -> Result<(), String>,
    parts: impl FnOnce(&Place, &Store, &Hidden) -> Result<Parts, String>,
) -> ExitCode {
    let mut is_new = false;
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some(NEW) => is_new = true,
        Some("--version" | "-V") => {
            println!("sepulkit-host {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }

        Some(other) => {
            eprintln!("sepulkit-host doesn't know \"{other}\".\n\n{HELP}");
            return ExitCode::from(2);
        }
    }
    let instance = link::instance();
    // This remembers it before it's gone from the environment.
    let _ = own_folder();
    mark_children();
    memory::prepare();
    // So that the host stays when the terminal of whoever has started it goes. It fails if that
    // has already happened.
    #[cfg(unix)]
    let _ = rustix::process::setsid();
    #[cfg(windows)]
    come_first();
    // Later, the programs that it starts would be in the way.
    sepulkit_contain::prepare();

    let place = match Place::from_env() {
        Ok(place) => place,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    // Before anything is written: in a folder that others can change, or as administrator, that
    // could go anywhere.
    if let Err(problem) = place.check() {
        eprintln!("{problem}");
        return ExitCode::FAILURE;
    }
    let log = Log::start(&place.logs());
    if let Err(error) = &log {
        eprintln!("Can't write a log: {error}");
    }
    if place.may_be_open() {
        let folder = place.folder.display();
        tracing::warn!("other users may be able to open {folder}, with all sessions in it");
    }
    let ran = || {
        let hidden = Hidden::default();
        let start = |instance| Supervised::start(&place, instance, is_new, &hidden);
        let supervised = instance.map(start);
        let supervised = supervised
            .transpose()
            .map_err(|error| Problem::Other(format!("Can't talk to the supervisor: {error}.")))?;
        if is_new {
            check(&place).map_err(Problem::Other)?;
        }
        run(&place, parts, supervised, hidden)
    };
    let code = |code: i32| u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from);
    let code = match ran() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Problem::InUse) => {
            tracing::info!("another host is already there");
            code(IN_USE)
        }
        Err(problem) => {
            tracing::error!("the host can't start: {problem}");
            eprintln!("{problem}");
            let path = match instance {
                Some(instance) => message::start_problem(&place.logs(), instance),
                None => place.logs().join(START_PROBLEM),
            };
            let _ = fs::write(path, problem.to_string());
            match problem {
                Problem::Here(_) => code(CANT_RUN_HERE),
                _ => ExitCode::FAILURE,
            }
        }
    };
    if let Ok(log) = log {
        log.flush();
    }
    code
}

/// The connection to the supervisor.
struct Supervised {
    link: Link,
    messages: UnboundedReceiver<ToHost>,
    /// The threads that serve clients, once there are any.
    front: Arc<OnceLock<Handle>>,
    /// Takes commands from the last host, until it's this one's turn.
    waiting: Option<heir::Waiting>,
}

impl Supervised {
    /// `is_new` if this host takes over from another one that's still there.
    fn start(place: &Place, instance: Uuid, is_new: bool, hidden: &Hidden) -> io::Result<Self> {
        let (to, messages) = unbounded_channel();
        let front = Arc::new(OnceLock::<Handle>::new());
        let own_link = Arc::new(OnceLock::<Link>::new());
        let listener = {
            let (front, link) = (front.clone(), own_link.clone());
            move |message| match message {
                // The supervisor wants to know whether clients get answers, so it's up to those
                // threads to show it.
                ToHost::Ping { .. } => {
                    if let (Some(front), Some(link)) = (front.get(), link.get()) {
                        let link = link.clone();
                        front.spawn(async move { link.beat() });
                    }
                }
                message => drop(to.send(message)),
            }
        };
        // Any other host starts because the last one is gone. If that's in the middle of a change, the
        // next one is already listening there.
        let waiting = is_new.then(|| heir::Waiting::start(place, instance, hidden));
        let waiting = waiting.transpose().unwrap_or_else(|error| {
            tracing::warn!(%error, "this host can't take over any commands");
            None
        });
        let takes_commands = waiting.as_ref().map(|waiting| waiting.pipe.clone());
        let link = Link::start(place, instance, takes_commands, listener)?;
        let _ = own_link.set(link.clone());
        Ok(Self {
            link,
            messages,
            front,
            waiting,
        })
    }

    /// Blocks until the supervisor wants this host to work. `None` if it should end instead.
    /// Otherwise, what it has said besides, and the commands from the last host.
    fn wait_for_turn(&mut self) -> Option<(Vec<ToHost>, Ongoing)> {
        self.link.set_phase(Phase::Ready);
        let mut others = Vec::new();
        loop {
            match self.messages.blocking_recv()? {
                ToHost::Do {
                    order: Order::TakeOver,
                    ..
                } => break,
                ToHost::Do {
                    order: Order::End, ..
                } => return None,
                other => others.push(other),
            }
        }
        self.link.set_phase(Phase::TakingOver);
        let ongoing = self.waiting.take().map(heir::Waiting::end);
        Some((others, ongoing.unwrap_or_default()))
    }
}

/// Listens to the supervisor until it wants this host to end. Returns the host that comes next, if that
/// one takes over commands.
async fn follow(
    host: Arc<Host>,
    before: Vec<ToHost>,
    mut messages: UnboundedReceiver<ToHost>,
) -> Option<Heir> {
    for message in before {
        handover::hear(&host, message).await;
    }
    while let Some(message) = messages.recv().await {
        if let ToHost::Do {
            order: Order::End,
            heir,
        } = message
        {
            return heir;
        }
        handover::hear(&host, message).await;
    }
    None
}

/// Runs a host until somebody wants it to end.
fn run(
    place: &Place,
    parts: impl FnOnce(&Place, &Store, &Hidden) -> Result<Parts, String>,
    mut supervised: Option<Supervised>,
    hidden: Hidden,
) -> Result<(), Problem> {
    let start = Instant::now();
    let settings = Settings::read(&place.folder).unwrap_or_else(|problem| {
        // The user needs a host to repair it.
        tracing::error!("{problem} The host starts without these settings.");
        Settings::careful()
    });
    let runtime = |name: &str, threads: Option<usize>| -> io::Result<Runtime> {
        let mut builder = Builder::new_multi_thread();
        builder.enable_all().thread_name(name);
        if let Some(threads) = threads {
            builder.worker_threads(threads);
        }
        builder.build()
    };
    let no_threads = |error: io::Error| Problem::Other(format!("Can't start threads: {error}."));
    // Clients get answers from these, whatever tools and models do with the others.
    let front = runtime("front", Some(2)).map_err(no_threads)?;
    let work = runtime("work", None).map_err(no_threads)?;

    let mut said = Vec::new();
    // What the last host has given to this one. If something goes wrong from here on, that ends with it.
    let mut ongoing = Ongoing::default();
    if let Some(supervised) = &mut supervised {
        let _ = supervised.front.set(front.handle().clone());
        let Some(before) = supervised.wait_for_turn() else {
            tracing::info!("nobody needs this host");
            return Ok(());
        };
        (said, ongoing) = before;
    }
    let link = supervised
        .as_ref()
        .map(|supervised| supervised.link.clone());
    // If it gets stuck, the user hears where.
    let begin = |what: &str| {
        if let Some(link) = &link {
            link.begin(what);
        }
    };
    begin("opening the sessions");
    let store = open_store(place, &front).map_err(|problem| match problem {
        Problem::Other(problem) if !has_room(place) => Problem::Here(problem),
        problem => problem,
    })?;
    begin("getting ready");
    keys::hide_all(&place.folder, &hidden);
    let parts = parts(place, &store, &hidden).map_err(Problem::Other)?;
    parts.ongoing.join(&ongoing);
    // Before anybody can start another command.
    let remove_left = parts.ongoing.give_folders(place.folder.join("temp"));
    let remembered = Remembered::open(&place.folder).map_err(Problem::Other)?;
    let is_new = remembered.is_new() && store.list()?.is_empty();
    let choices = Choices::open(&place.folder, &settings, &remembered, is_new);
    let own = own_folder().map_err(|error| Problem::Other(error.to_string()))?;
    let handover = Handover::new(&place.folder, &own, link.clone(), parts.patience);
    let stop = CancellationToken::new();
    let devices = Devices::open(&place.folder, work.handle().clone(), stop.clone());
    let devices = devices.map_err(Problem::Other)?;
    let websocket_port = settings.websocket_port;
    let ends = (work.handle().clone(), stop.clone());
    let found = Found {
        settings,
        choices,
        store,
        remembered,
        devices,
        handover,
        hidden,
    };
    let host = Arc::new(Host::new(&place.folder, found, parts, ends)?);
    host.extensions.connect(&host);
    host.automations.tell_check(automations::Check::new(&host));
    begin("opening the pipe for clients");
    let listener = front.block_on(Listener::bind(&place.pipe));
    let listener = listener.map_err(|error| {
        let pipe = place.pipe.display();
        Problem::Other(format!("Can't open {pipe} for clients: {error}."))
    })?;
    // Before any client can ask for something that's in there.
    host.imports.start(&host);
    host.said.start(&host);
    handover::go_on(&host);
    let (prepared, cut_off, sessions, clients) = front.block_on(async {
        tokio::spawn(listen(host.clone(), listener));
        if let Some(link) = &link {
            link.finish();
            link.set_phase(Phase::Serving);
        }
        tracing::info!(
            version = host.identity.version,
            process = host.identity.process,
            folder = %place.folder.display(),
            time = ?start.elapsed(),
            "the host is ready"
        );
        tokio::spawn(network::listen(host.clone()));
        if let Some(port) = websocket_port {
            open_websocket(&host, &place.folder, port).await;
        }
        work.spawn(host.clone().follow_models());
        work.spawn_blocking({
            let host = host.clone();
            move || go_on(&host)
        });
        work.spawn_blocking(remove_left);
        work.spawn_blocking({
            let host = host.clone();
            move || host.finish_leaves()
        });
        work.spawn_blocking({
            let host = host.clone();
            move || host.notices.complete(&host)
        });
        work.spawn(automations::run(host.clone()));
        work.spawn({
            let extensions = host.extensions.all.clone();
            async move { extensions.check_again().await }
        });
        work.spawn(imports::watch(host.clone()));
        work.spawn(sweep(host.clone()));
        work.spawn(clean(host.clone()));
        let versions = Versions::of(&place.folder);
        work.spawn(heir::keep_versions(host.ongoing.clone(), versions));
        let watch = tokio::spawn(watch(host.clone()));
        let wanted_by_supervisor = async {
            match supervised {
                Some(supervised) => follow(host.clone(), said, supervised.messages).await,
                None => std::future::pending().await,
            }
        };

        let heir = tokio::select! {
            () = stop.cancelled() => None,
            () = wanted_by_system() => {
                tracing::info!("the system wants the host to end");
                host.handover.leave();
                None
            }
            heir = wanted_by_supervisor => {
                tracing::info!(?heir, "the supervisor wants the host to end");
                heir
            }
        };
        let wanted = Instant::now();
        let until = wanted + LONGEST_END;
        let has_heir = heir.is_some();
        let visits = {
            let host = host.clone();
            work.spawn_blocking(move || host.devices.save_visits())
        };
        if let Some(heir) = heir {
            heir::give(&host, &heir).await;
            host.looks.close();
            let all = async { tokio::join!(visits, host.looks.wait()) };
            let _ = timeout(LONGEST_STEP, all).await;
            // From here on, nobody has a host until the next one is there.
            host.store.leave_logs();
        }
        let prepared = wanted.elapsed();
        let cut_off = Instant::now();
        stop.cancel();
        host.sessions.tell_all(|| Job::Stop);
        let waiting = {
            let host = host.clone();
            work.spawn_blocking(move || {
                host.imports.stop();
                host.said.stop();
                let left = || until.saturating_duration_since(Instant::now());
                let is_empty = host.sessions.wait_until_empty(left());
                // Another host would do that, and it waits for this one.
                if !has_heir {
                    host.ongoing.wait_for_folders(left());
                }
                is_empty
            })
        };
        if !waiting.await.unwrap_or(false) {
            tracing::warn!("the host ends although some sessions haven't stopped");
        }
        let sessions = cut_off.elapsed();
        watch.abort();
        // Whoever has just asked for something still gets the answer.
        host.connections.close();
        let _ = timeout(connection::LONGEST_GOODBYE, host.connections.wait()).await;
        (prepared, cut_off, sessions, cut_off.elapsed())
    });
    // What's left are tools that nobody waits for.
    front.shutdown_timeout(Duration::from_secs(1));
    work.shutdown_timeout(Duration::from_secs(1));
    if let Some(link) = link {
        // If the user wants this host to end, no other one should start.
        link.say_goodbye();
    }
    // Everybody was cut off for as long as this took. The others say what it has waited for.
    let took = cut_off.elapsed();
    tracing::info!(?prepared, ?sessions, ?clients, ?took, "the host has ended");
    Ok(())
}

/// Whether anything can be written at all.
fn has_room(place: &Place) -> bool {
    let path = place.folder.join("room");
    let written = fs::write(&path, vec![0; LEAST_ROOM]);
    let _ = fs::remove_file(&path);
    written.is_ok()
}

fn open_store(place: &Place, front: &Runtime) -> Result<Store, Problem> {
    let start = Instant::now();
    loop {
        match Store::open(&place.folder, Duration::from_millis(100)) {
            Err(StoreError::InUse) => {}
            result => {
                let store = result?;
                // Whoever waits for the lock wants to replace this program, for example.
                store.lock_until_exit()?;
                return Ok(store);
            }
        }
        // If the other host answers, nobody needs this one. If not, it may be about to end.
        let answers = front.block_on(pipe::connect(&place.pipe)).is_ok();
        if answers || start.elapsed() > LONGEST_WAIT {
            return Err(Problem::InUse);
        }
    }
}

async fn listen(host: Arc<Host>, mut listener: Listener) {
    loop {
        let accepted = tokio::select! {
            accepted = listener.accept() => accepted,
            () = host.stop.cancelled() => return,
        };
        match accepted {
            Ok(stream) => {
                let ends = connection::over_pipe(stream);
                tokio::spawn(connection::serve(host.clone(), ends, Who::Here));
            }
            Err(error) => {
                tracing::warn!(%error, "couldn't accept a client");
                sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

/// If it doesn't work, everything else still does.
async fn open_websocket(host: &Arc<Host>, folder: &Path, port: u16) {
    let opened = async {
        let key = websocket::Key::load(folder)?;
        Ok::<_, io::Error>((websocket::bind(port).await?, key))
    };
    match opened.await {
        Ok((listener, key)) => {
            tracing::info!(port, "the WebSocket is open");
            tokio::spawn(websocket::listen(host.clone(), listener, key));
        }
        Err(error) => tracing::error!(port, %error, "couldn't open the WebSocket"),
    }
}

/// Goes on with the sessions that weren't finished when the last host ended. Blocks until it's
/// clear which ones that are.
fn go_on(host: &Arc<Host>) {
    let mut pause = Duration::from_secs(1);
    let mut sessions = loop {
        match host.store.unfinished() {
            Ok(sessions) => break sessions,
            Err(error) => {
                tracing::error!(%error, "couldn't find out which sessions are unfinished");
            }
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_secs(60));
        if host.stop.is_cancelled() {
            return;
        }
    };
    // The last host may have given us something that it couldn't save any more. Whoever opens its session
    // notices that.
    let given = host.ongoing.sessions().into_iter();
    let given: Vec<_> = given.filter(|it| !sessions.contains(it)).collect();
    sessions.extend(given);
    tracing::info!(count = sessions.len(), "going on with unfinished sessions");
    host.handover.sessions_go_on(host, &sessions);
    for session in sessions {
        host.sessions.send(host, session, Job::GoOn { failures: 0 });
    }
}

/// Now and then, deletes what sessions have left behind that are gone.
async fn sweep(host: Arc<Host>) {
    let often = host.keep_content / 4;
    let mut pause = often.min(FIRST_SWEEP);
    loop {
        sleep(pause).await;
        pause = often;
        let host = host.clone();
        let swept = tokio::task::spawn_blocking(move || {
            let is_needed = host.store.needs_sweep();
            is_needed.then(|| host.store.sweep(host.keep_content))
        });
        match swept.await {
            Ok(Some(Ok(Swept { files, bytes, left }))) => {
                tracing::info!(files, bytes, left, "deleted images that no session has");
            }
            Ok(Some(Err(error))) => {
                tracing::warn!(%error, "couldn't look for images that no session has");
            }
            Ok(None) | Err(_) => {}
        }
    }
}

/// The same for what agents have thrown away. If a disk gets full, that has to go soon.
async fn clean(host: Arc<Host>) {
    loop {
        sleep(CLEAN).await;
        let host = host.clone();
        let _ = tokio::task::spawn_blocking(move || (host.clean)()).await;
    }
}

async fn watch(host: Arc<Host>) {
    let mut ticks = interval(Duration::from_secs(5));
    loop {
        ticks.tick().await;
        host.sessions.report_slow_jobs();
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

/// Everything that the host starts gets the mark from it, and so do the commands of agents. If one of
/// them starts another host, for example for a test, our supervisor has nothing to do with that one.
#[allow(unsafe_code)]
fn mark_children() {
    // SAFETY: Nobody reads the environment at the same time, because there's no other thread yet.
    unsafe {
        std::env::set_var(AGENT_MARK, "1");
        // An agent may have started this one.
        std::env::remove_var(ZONE_MARK);
        std::env::remove_var(WORK_MARK);
        std::env::remove_var(CALL_MARK);
        std::env::remove_var(AGENT_SESSION);
        std::env::remove_var(INSTANCE);
        std::env::remove_var(VERSION_FOLDER);
    }
}

/// Agents run builds that keep the whole computer busy. People still want an answer at once. The
/// commands of agents don't inherit this.
#[cfg(windows)]
#[allow(unsafe_code)]
fn come_first() {
    use windows_sys::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
    };
    // SAFETY: The handle always refers to this process, and there are no pointers.
    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
}
