//! Kedge's desktop app.

// Otherwise, Windows opens a terminal next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod program;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    program::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("The desktop app only exists on Windows so far. `kedge` works in every terminal.");
    std::process::ExitCode::FAILURE
}
