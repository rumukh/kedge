//! The real supervisor, but with less patience. So the tests don't take minutes.

use std::{process::ExitCode, time::Duration};

use kedge_supervisor::{
    machine::Limits,
    run::{self, Options},
};

fn main() -> ExitCode {
    let limits = Limits {
        probation: Duration::from_millis(500),
        proof: Duration::from_secs(20),
        // Some tests kill one host after the other.
        longest_pause: Duration::from_millis(500),
        ..Limits::default()
    };
    run::main_with(Options {
        limits,
        guard: Duration::from_millis(500),
    })
}
