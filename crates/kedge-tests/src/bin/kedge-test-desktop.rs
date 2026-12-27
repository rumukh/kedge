//! The desktop app for tests. Cargo only tells tests where the programs of their own crate are.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    kedge_desktop::program::run(true)
}

#[cfg(not(windows))]
fn main() {}
