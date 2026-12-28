//! How the host starts and ends.

use std::{
    fs, io,
    path::Path,
    process::ExitCode,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use kedge_link::{
    AGENT_MARK,
    client::{IN_USE, START_PROBLEM},
    pipe::{self, Listener},
    place::Place,
};
use kedge_store::{Store, StoreError, Swept};
use tokio::{
    runtime::{Builder, Runtime},
    time::{interval, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
use crate::service;
use crate::{
    Parts,
    connection::{self, Who},
    devices::Devices,
    host::Host,
    log::Log,
    network,
    session::Job,
    settings::{Remembered, Settings},
    websocket,
};

/// How long a new host waits for one that's about to end.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How long everything that runs may take to stop. Sessions give up a little earlier.
const LONGEST_END: Duration = Duration::from_secs(28);

/// Right after the start, everything else needs the disk.
const FIRST_SWEEP: Duration = Duration::from_secs(600);

/// Why a host doesn't run.
#[derive(Debug, thiserror::Error)]
enum Problem {
    #[error("Another Kedge host is already using this folder.")]
    InUse,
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
The background part of Kedge. Clients such as `kedge` start it when they need it.

Usage: kedge-host [--service]

  --service     for systems that start it with the computer, see `kedge service`: it gets the
                environment of the user's shell, and starts again when it ends

Environment:
  KEDGE_FOLDER  where everything is kept, instead of the usual folder
  KEDGE_PIPE    the name of the pipe or socket for clients
  KEDGE_LOG     how much goes into the log, for example `debug`
  KEDGE_COPILOT_RUNTIME
                a `copilot-runtime` to use, instead of downloading the official one";

/// The whole program with these parts.
pub fn main_with(parts: impl FnOnce(&Place, &Store) -> Result<Parts, String>) -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version" | "-V") => {
            println!("kedge-host {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        #[cfg(unix)]
        Some("--service") => return service::run(),
        #[cfg(unix)]
        Some(service::PRINT_ENVIRONMENT) => {
            let mark = std::env::args().nth(2).unwrap_or_default();
            let printed = service::print_environment(&mark);
            return printed.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS);
        }
        Some(other) => {
            eprintln!("kedge-host doesn't know \"{other}\".\n\n{HELP}");
            return ExitCode::from(2);
        }
    }
    mark_children();
    // So that the host stays when the terminal of whoever has started it goes. It fails if that
    // has already happened.
    #[cfg(unix)]
    let _ = rustix::process::setsid();
    #[cfg(windows)]
    come_first();
    // Later, the programs that it starts would be in the way.
    kedge_contain::prepare();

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
    let code = match run(&place, parts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Problem::InUse) => {
            tracing::info!("another host is already there");
            u8::try_from(IN_USE).map_or(ExitCode::FAILURE, ExitCode::from)
        }
        Err(Problem::Other(problem)) => {
            tracing::error!("the host can't start: {problem}");
            eprintln!("{problem}");
            let _ = fs::write(place.logs().join(START_PROBLEM), problem);
            ExitCode::FAILURE
        }
    };
    if let Ok(log) = log {
        log.flush();
    }
    code
}

/// Runs a host until a client or the system wants it to end.
fn run(
    place: &Place,
    parts: impl FnOnce(&Place, &Store) -> Result<Parts, String>,
) -> Result<(), Problem> {
    let start = Instant::now();
    let settings = Settings::read(&place.folder).unwrap_or_else(|problem| {
        // The user needs a host to repair it.
        tracing::error!("{problem} The host starts without these settings.");
        Settings::default()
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

    let store = open_store(place, &front)?;
    let parts = parts(place, &store).map_err(Problem::Other)?;
    let remembered = Remembered::open(&place.folder).map_err(Problem::Other)?;
    let stop = CancellationToken::new();
    let devices = Devices::open(&place.folder, work.handle().clone(), stop.clone());
    let devices = devices.map_err(Problem::Other)?;
    let websocket_port = settings.websocket_port;
    let ends = (work.handle().clone(), stop.clone());
    let folder = &place.folder;
    let host = Host::new(folder, settings, store, remembered, devices, parts, ends)?;
    let host = Arc::new(host);
    host.extensions.connect(&host);
    let listener = front.block_on(Listener::bind(&place.pipe));
    let listener = listener.map_err(|error| {
        let pipe = place.pipe.display();
        Problem::Other(format!("Can't open {pipe} for clients: {error}."))
    })?;
    // Before any client can ask for something that's in there.
    host.imports.start(&host);
    front.block_on(async {
        tokio::spawn(listen(host.clone(), listener));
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
        work.spawn({
            let extensions = host.extensions.all.clone();
            async move { extensions.check_again().await }
        });
        work.spawn(sweep(host.clone()));
        let watch = tokio::spawn(watch(host.clone()));

        tokio::select! {
            () = stop.cancelled() => {}
            () = wanted_by_system() => tracing::info!("the system wants the host to end"),
        }
        stop.cancel();
        host.sessions.tell_all(|| Job::Stop);
        let waiting = {
            let host = host.clone();
            work.spawn_blocking(move || {
                host.imports.stop();
                host.sessions.wait_until_empty(LONGEST_END)
            })
        };
        if !waiting.await.unwrap_or(false) {
            tracing::warn!("the host ends although some sessions haven't stopped");
        }
        watch.abort();
        // Whoever has just asked for something still gets the answer.
        host.connections.close();
        let _ = timeout(connection::LONGEST_GOODBYE, host.connections.wait()).await;
    });
    // What's left are tools that nobody waits for.
    front.shutdown_timeout(Duration::from_secs(1));
    work.shutdown_timeout(Duration::from_secs(1));
    tracing::info!("the host has ended");
    Ok(())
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
    let sessions = loop {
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
    tracing::info!(count = sessions.len(), "going on with unfinished sessions");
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

/// Everything that the host starts gets this from it, and so do the commands of agents.
#[allow(unsafe_code)]
fn mark_children() {
    // SAFETY: Nobody reads the environment at the same time, because there's no other thread yet.
    unsafe { std::env::set_var(AGENT_MARK, "1") };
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
