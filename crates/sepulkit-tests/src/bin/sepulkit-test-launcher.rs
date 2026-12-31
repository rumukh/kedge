//! What's in `bin` of each version. Its own name says which program it starts.

use std::process::ExitCode;

fn main() -> ExitCode {
    sepulkit_supervisor::launch::main()
}
