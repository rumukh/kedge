//! The real host. Cargo only tells tests where the programs of their own crate are.

use std::process::ExitCode;

fn main() -> ExitCode {
    sepulkit_tests::needs_a_folder();
    sepulkit_host::main()
}
