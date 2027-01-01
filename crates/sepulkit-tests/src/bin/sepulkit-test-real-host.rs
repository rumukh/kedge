//! The real host. Cargo only tells tests where the programs of their own crate are.

use std::{env, fs, path::Path, process::ExitCode};

use sepulkit_tests::hosts;

fn main() -> ExitCode {
    sepulkit_tests::needs_a_folder();
    if let Some(folder) = env::var_os("SEPULKIT_FOLDER") {
        // So that a test can kill it.
        let folder = Path::new(&folder);
        fs::create_dir_all(folder).expect("it's the folder of a test");
        hosts::write_down(folder).expect("the folder is there");
    }
    sepulkit_host::main()
}
