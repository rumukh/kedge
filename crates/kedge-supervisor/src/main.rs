//! The program that starts Kedge's host and keeps it running. See the library for how it works.

use std::process::ExitCode;

fn main() -> ExitCode {
    kedge_supervisor::run::main()
}
