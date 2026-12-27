//! The program around the app: where everything is, and a log for whoever looks for a mistake.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use kedge_link::{client::HostProgram, place::Place};
use tracing_subscriber::EnvFilter;

use crate::{
    single,
    view::{
        app::{self, Start},
        system,
    },
};

/// The log starts anew when it has this size.
const LARGEST_LOG: u64 = 4 * 1024 * 1024;

/// For `is_test`, see [`Start::is_test`].
pub fn run(is_test: bool) -> ExitCode {
    system::warm_up();
    let fail = |problem: String| {
        tracing::error!("{problem}");
        eprintln!("{problem}");
        // There's no terminal behind a window.
        if !is_test {
            system::show_problem(&problem);
        }
        ExitCode::FAILURE
    };
    let place = match Place::from_env() {
        Ok(place) => place,
        Err(error) => return fail(format!("Kedge can't start: {error}")),
    };
    start_log(&place.logs());
    let _lock = match single::enter(&app::folder(&place), &place.pipe) {
        Ok(Some(lock)) => lock,
        Ok(None) => return ExitCode::SUCCESS,
        Err(error) => return fail(error.to_string()),
    };
    let host = HostProgram {
        path: host_program(),
        arguments: Vec::new(),
    };
    let start = Start {
        place,
        host: Some(host),
        is_test,
    };
    match app::run(start, |_, _| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => fail(format!("Kedge can't start: {error}")),
    }
}

/// It's next to this program, unless `KEDGE_HOST` says otherwise.
fn host_program() -> PathBuf {
    if let Some(path) = env::var_os("KEDGE_HOST").filter(|path| !path.is_empty()) {
        return path.into();
    }
    let name = format!("kedge-host{}", env::consts::EXE_SUFFIX);
    match env::current_exe() {
        Ok(program) => program.with_file_name(name),
        Err(_) => name.into(),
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
    let filter = EnvFilter::try_from_env("KEDGE_LOG");
    let filter = filter.unwrap_or_else(|_| EnvFilter::new("warn,kedge_desktop=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(log))
        .init();
    std::panic::set_hook(Box::new(|panic| {
        let place = std::backtrace::Backtrace::force_capture();
        tracing::error!("{panic}\n{place}");
    }));
}
