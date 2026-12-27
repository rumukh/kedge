//! The program around the app: where everything is, and a log for whoever looks for a mistake.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use kedge_desktop::view::app::{self, Start};
use kedge_link::{client::HostProgram, place::Place};
use tracing_subscriber::EnvFilter;

/// The log starts anew when it has this size.
const LARGEST_LOG: u64 = 4 * 1024 * 1024;

pub fn main() -> ExitCode {
    let place = match Place::from_env() {
        Ok(place) => place,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    start_log(&place.logs());
    let host = HostProgram {
        path: host_program(),
        arguments: Vec::new(),
    };
    let start = Start {
        place,
        host: Some(host),
        is_test: false,
    };
    match app::run(start, |_, _| {}) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("the app can't start: {error}");
            eprintln!("Kedge can't start: {error}");
            ExitCode::FAILURE
        }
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
fn start_log(folder: &Path) {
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
