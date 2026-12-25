//! Processes, and groups of processes that end together.

use std::path::Path;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

/// What to start.
#[derive(Clone, Copy)]
pub enum What<'a> {
    Program(&'a Path, &'a [String]),
    /// A command line for the shell of the system.
    Shell(&'a str),
}
