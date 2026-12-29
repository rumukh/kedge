//! Sepulkit's desktop app.

// Otherwise, Windows opens a terminal next to the window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    sepulkit_desktop::program::run(false)
}
