//! The real supervisor, but with less patience. So the tests don't take minutes.

use std::{process::ExitCode, time::Duration};

use sepulkit_supervisor::{
    machine::Limits,
    run::{self, Options},
};
use sepulkit_tests::{PROOF, needs_a_folder};

fn main() -> ExitCode {
    needs_a_folder();
    let proof = std::env::var(PROOF).ok();
    let proof = proof.map_or(20_000, |proof| proof.parse().expect("a number"));
    let limits = Limits {
        probation: Duration::from_millis(500),
        proof: Duration::from_millis(proof),
        // Some tests kill one host after the other.
        longest_pause: Duration::from_millis(500),
        ..Limits::default()
    };
    run::main_with(Options {
        limits,
        guard: Duration::from_millis(500),
    })
}
