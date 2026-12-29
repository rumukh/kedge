//! The program that starts Sepulkit's host and keeps it running. See the library for how it works.

use std::process::ExitCode;

fn main() -> ExitCode {
    sepulkit_supervisor::run::main()
}
