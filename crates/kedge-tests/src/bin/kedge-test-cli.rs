//! `kedge` for tests. Cargo only tells tests where the programs of their own crate are.

use std::{
    env,
    fs::File,
    path::Path,
    process::{self, ExitCode},
    sync::Arc,
};

use kedge_tests::CLIENT_LOGS;
use tracing::Level;

fn main() -> ExitCode {
    if let Some(folder) = env::var_os(CLIENT_LOGS) {
        let log = Path::new(&folder).join(format!("{}.log", process::id()));
        let log = File::create(log).expect("the folder for logs is there");
        tracing_subscriber::fmt()
            .with_max_level(Level::DEBUG)
            .with_ansi(false)
            .with_writer(Arc::new(log))
            .init();
    }
    kedge_cli::main()
}
