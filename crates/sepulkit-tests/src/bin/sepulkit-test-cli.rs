//! `sepulkit` for tests. Cargo only tells tests where the programs of their own crate are.

use std::{
    env,
    fs::File,
    path::Path,
    process::{self, ExitCode},
    sync::Arc,
};

use sepulkit_tests::{CLIENT_LOGS, hosts, needs_a_folder};
use tracing::Level;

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
    sepulkit_cli::main()
}
