//! Headless Kedge host. It will own sessions, the agent loop, tools and storage.

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("kedge-host {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("kedge-host doesn't do anything yet. See docs/design.md for the plan.");
            ExitCode::FAILURE
        }
    }
}
