//! The program around the app: where everything is, and a log for whoever looks for a mistake.

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{self, ExitCode},
    sync::Arc,
};

use sepulkit_link::{extensions::pictures::DRAW, logs::is_discreet, memory, place::Place};
use sepulkit_supervisor::{
    launch::{self, IN_THE_WAY, LAUNCHED, PROBLEM},
    platform::no_error_dialogs,
    run::{CHECK, own_folder},
    start::host_program,
};
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

use crate::{
    change::{NEXT, Versioned, WITHOUT},
    single::{self, Lock},
    view::{
        app::{self, Running, Start},
        artist,
        next::Changer,
        system,
    },
};

/// The log starts anew when it has this size.
const LARGEST_LOG: u64 = 4 * 1024 * 1024;

/// What other programs of Sepulkit can tell it. Users have no reason to do this.
#[derive(Default)]
struct Arguments {
    is_check: bool,
    /// Asks only for the version of this program.
    is_question: bool,
    /// Draws panels for an agent, see [`DRAW`].
    draws: bool,
    last: Option<PathBuf>,
    without: Option<String>,
}

impl Arguments {
    fn read(mut arguments: impl Iterator<Item = OsString>) -> Self {
        let mut read = Self::default();
        while let Some(argument) = arguments.next() {
            match argument.to_str() {
                Some(CHECK) => read.is_check = true,
                Some(launch::CHECK) => read.is_question = true,
                Some(DRAW) => read.draws = true,
                Some(NEXT) => read.last = arguments.next().map(Into::into),
                Some(WITHOUT) => {
                    let version = arguments.next();
                    read.without = version.and_then(|version| version.into_string().ok());
                }
                _ => {}
            }
        }
        read
    }
}

/// For `is_test`, see [`Start::is_test`].
pub fn run(is_test: bool) -> ExitCode {
    run_with(is_test, |_, _| {})
}

/// `then` is called once the window is there.
pub fn run_with(
    is_test: bool,
    then: impl FnOnce(Running, &mut gpui_kit::AsyncApp) + 'static,
) -> ExitCode {
    memory::prepare();
    // If it crashes, whoever watches it has to know that at once.
    no_error_dialogs();
    let arguments = Arguments::read(env::args_os().skip(1));
    if arguments.is_question {
        let _ = writeln!(
            io::stdout(),
            "sepulkit-desktop {}",
            env!("CARGO_PKG_VERSION")
        );
        return ExitCode::SUCCESS;
    }
    if arguments.draws {
        return draw();
    }
    let end = match arguments.is_check {
        true => check(),
        // If the window is hidden, nobody should hear anything from it either.
        false => start(arguments, is_test || system::is_hidden(), then),
    };
    system::end_soon();
    end
}

/// Each way to an end leaves a line in the log. Without one, the process has crashed, or somebody
/// else has ended it.
fn start(
    arguments: Arguments,
    is_test: bool,
    then: impl FnOnce(Running, &mut gpui_kit::AsyncApp) + 'static,
) -> ExitCode {
    system::warm_up();
    // Several can write into the log at the same time.
    let process = process::id();
    let fail = |kind: &str, problem: String| {
        tracing::error!(process, "{problem}");
        eprintln!("{problem}");
        // There's no terminal behind a window.
        system::show_problem(kind, &problem, is_test);
        ExitCode::FAILURE
    };
    let cant_start = |error: io::Error| format!("Sepulkit can't start: {error}");
    let (place, own) = match (Place::from_env(), own_folder()) {
        (Ok(place), Ok(own)) => (place, own),
        (Err(error), _) | (_, Err(error)) => return fail(IN_THE_WAY, cant_start(error)),
    };
    start_log(&place.logs());
    let version = env!("CARGO_PKG_VERSION");
    tracing::info!(process, version, "the app starts");
    let folder = app::folder(&place);
    let lock = match arguments.last {
        // It belongs to the last app until that one says so.
        Some(_) => Lock::open(&folder).map(Some),
        None => single::enter(&folder, &place.pipe),
    };
    let lock = match lock {
        Ok(Some(lock)) => Arc::new(lock),
        Ok(None) => {
            tracing::info!(
                process,
                "the app ends, because another one shows its window"
            );
            return ExitCode::SUCCESS;
        }
        Err(error) => return fail(IN_THE_WAY, error.to_string()),
    };
    let start = Start {
        host: Some(host_program(&place, &own)),
        is_test,
        changer: Some(Changer {
            versioned: Versioned::new(place.clone(), &own),
            lock,
            without: arguments.without,
        }),
        last: arguments.last,
        place,
    };
    match app::run(start, then) {
        Ok(()) => {
            tracing::info!(process, "the app ends");
            ExitCode::SUCCESS
        }
        Err(error) => fail(PROBLEM, cant_start(error)),
    }
}

/// Says something to the program that watches this one. Returns whether there is one.
pub fn tell_launcher(words: &str) -> bool {
    let is_watched = env::var_os(LAUNCHED).is_some();
    if is_watched {
        // It has gone if nobody listens.
        let words = words.replace(['\r', '\n'], " ");
        let _ = writeln!(io::stdout(), "{words}");
    }
    is_watched
}

/// For whoever wants to change to this version, see [`CHECK`].
fn check() -> ExitCode {
    match app::check() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

/// For the host, see [`DRAW`].
fn draw() -> ExitCode {
    match Place::from_env().and_then(|place| artist::run(&place)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("{problem}");
            ExitCode::FAILURE
        }
    }
}

/// Without a log, the app works all the same.
pub fn start_log(folder: &Path) {
    let path = folder.join("desktop.log");
    let _ = fs::create_dir_all(folder);
    if fs::metadata(&path).is_ok_and(|log| log.len() > LARGEST_LOG) {
        let _ = fs::rename(&path, folder.join("desktop.old.log"));
    }
    let Ok(log) = fs::File::options().create(true).append(true).open(path) else {
        return;
    };
    let filter = EnvFilter::try_from_env("SEPULKIT_LOG");
    let filter = filter.unwrap_or_else(|_| EnvFilter::new("warn,sepulkit_desktop=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(log))
        .finish()
        .with(filter_fn(is_discreet))
        .init();
    std::panic::set_hook(Box::new(|panic| {
        let place = std::backtrace::Backtrace::force_capture();
        tracing::error!("{panic}\n{place}");
    }));
}
