//! `kedge` for tests. Cargo only tells tests where the programs of their own crate are.

use std::process::ExitCode;

fn main() -> ExitCode {
    kedge_cli::main()
}
