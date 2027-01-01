//! The real supervisor, but with less patience. So the tests don't take minutes.

use std::{process::ExitCode, time::Duration};

use sepulkit_supervisor::{
    machine::Limits,
    run::{self, Options},
};
use sepulkit_tests::{PROBATION, PROOF, needs_a_folder};

fn main() -> ExitCode {
    needs_a_folder();
    let given = |name: &str, usual: u64| {
        let time = std::env::var(name).ok();
        let time = time.map_or(usual, |time| time.parse().expect("a number"));
        Duration::from_millis(time)
    };
    let limits = Limits {
        probation: given(PROBATION, 500),
        proof: given(PROOF, 20_000),
        // Some tests kill one host after the other.
        longest_pause: Duration::from_millis(500),
        ..Limits::default()
    };
    run::main_with(Options {
        limits,
        guard: Duration::from_millis(500),
    })
}
