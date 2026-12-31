//! Starts the desktop app of the version that counts. If its window doesn't come, this offers the
//! way back to an earlier version, because without a window, users couldn't look for it anywhere.
//!
//! As `sepulkit-supervisor`, it starts everything but the window. Windows does that when the user signs in.

// Otherwise, Windows opens a terminal next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() -> ExitCode {
    windows::main()
}

/// Everywhere else, programs for terminals have windows, too.
#[cfg(not(windows))]
fn main() -> ExitCode {
    sepulkit_supervisor::launch::main()
}
