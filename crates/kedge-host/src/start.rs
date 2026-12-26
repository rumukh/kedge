//! How the host starts and ends.

use std::{
    fs, io,
    path::Path,
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kedge_link::{
    AGENT_MARK,
    client::{IN_USE, START_PROBLEM},
    pipe::{self, Listener},
    place::{Place, is_administrator},
};
use kedge_store::{Store, StoreError};
use tokio::{
    runtime::{Builder, Runtime},
    time::{interval, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use crate::{
    Parts, connection,
    host::Host,
    session::Job,
    settings::{Remembered, Settings},
    websocket,
};

/// How long a new host waits for one that's about to end.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How long everything that runs may take to stop. Sessions give up a little earlier.
const LONGEST_END: Duration = Duration::from_secs(28);

const LARGEST_LOG: u64 = 10 * 1024 * 1024;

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

Usage: kedge-host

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

    let place = match Place::from_env() {
        Ok(place) => place,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let _ = fs::create_dir_all(place.logs());
    if let Err(error) = start_log(&place.logs()) {
        eprintln!("Can't write a log: {error}");
    }
    match run(&place, parts) {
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
    }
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
    place.check_access().map_err(Problem::Other)?;
    if is_administrator() && !settings.administrator {
        let settings = place.folder.join("settings.json");
        return Err(Problem::Other(format!(
            "Kedge doesn't run as administrator, because its agents could then change everything \
             on this computer. Start it from an ordinary terminal, or put {{ \"administrator\": \
             true }} into {}.",
            settings.display()
        )));
    }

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
    let work_here = work.handle().clone();
    let host = Host::new(store, remembered, parts, work_here, stop.clone())?;
    let host = Arc::new(host);
    let listener = front.block_on(async { Listener::bind(&place.pipe) });
    let listener = listener.map_err(|error| {
        let pipe = place.pipe.display();
        Problem::Other(format!("Can't open {pipe} for clients: {error}."))
    })?;
    front.block_on(async {
        tokio::spawn(listen(host.clone(), listener));
        tracing::info!(
            version = host.identity.version,
            process = host.identity.process,
            folder = %place.folder.display(),
            time = ?start.elapsed(),
            "the host is ready"
        );
        if let Some(port) = settings.websocket_port {
            open_websocket(&host, &place.folder, port).await;
        }
        work.spawn(host.clone().follow_models());
        work.spawn(host.clone().find_account());
        work.spawn_blocking({
            let host = host.clone();
            move || go_on(&host)
        });
        let watch = tokio::spawn(watch(host.clone()));

        tokio::select! {
            () = stop.cancelled() => {}
            () = wanted_by_system() => tracing::info!("the system wants the host to end"),
        }
        stop.cancel();
        host.sessions.tell_all(|| Job::Stop);
        let waiting = {
            let host = host.clone();
            work.spawn_blocking(move || host.sessions.wait_until_empty(LONGEST_END))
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
                tokio::spawn(connection::serve(host.clone(), ends));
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

/// Sessions that weren't finished when the last host ended.
fn go_on(host: &Arc<Host>) {
    match host.store.unfinished() {
        Ok(sessions) => {
            tracing::info!(count = sessions.len(), "going on with unfinished sessions");
            for session in sessions {
                host.sessions.send(host, session, Job::GoOn { failures: 0 });
            }
        }
        Err(error) => tracing::error!(%error, "couldn't find out which sessions are unfinished"),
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

/// Keeps the last log when the current one is full.
fn start_log(folder: &Path) -> io::Result<()> {
    let path = folder.join("host.log");
    if fs::metadata(&path).is_ok_and(|log| log.len() > LARGEST_LOG) {
        fs::rename(&path, folder.join("host.old.log"))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let filter = EnvFilter::try_from_env("KEDGE_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(false)
        .with_writer(Mutex::new(file))
        .try_init()
        .map_err(io::Error::other)
}
