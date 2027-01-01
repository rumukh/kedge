//! `sepulkit` for tests. Cargo only tells tests where the programs of their own crate are.

use std::{
    env,
    fs::File,
    panic::resume_unwind,
    path::Path,
    process::{self, ExitCode},
    sync::Arc,
    thread,
};

use sepulkit_tests::{CLIENT_LOGS, WINDOW, hosts, needs_a_folder};
use tracing::Level;

/// On Windows, the first thread only has a small stack. This is even less, and the same everywhere, so
/// the tests notice if something needs more there.
const FIRST_STACK: usize = 128 << 10;

fn main() -> ExitCode {
    needs_a_folder();
    if let Some(folder) = env::var_os(CLIENT_LOGS) {
        let folder = Path::new(&folder);
        hosts::write_down(folder).expect("the folder for logs is there");
        let log = File::create(folder.join(format!("{}.log", process::id())));
        let log = log.expect("the folder for logs is there");
        tracing_subscriber::fmt()
            .with_max_level(Level::DEBUG)
            .with_ansi(false)
            .with_writer(Arc::new(log))
            .init();
    }
    if let Ok(more) = env::var(WINDOW) {
        let more = more.split_whitespace().map(str::to_owned);
        let _ = sepulkit_cli::WINDOW_FOR_TESTS.set(more.collect());
    }
    let first = thread::Builder::new().stack_size(FIRST_STACK);
    let first = first.spawn(sepulkit_cli::main);
    let done = first.expect("there's room for a thread").join();
    done.unwrap_or_else(|crash| resume_unwind(crash))
}
