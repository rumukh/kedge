//! Starts a program of the version that counts, in the terminal or as a service. Its own name says
//! which one, such as `kedge`. See `kedge_supervisor::launch`.

use std::process::ExitCode;

fn main() -> ExitCode {
    kedge_supervisor::launch::main()
}
