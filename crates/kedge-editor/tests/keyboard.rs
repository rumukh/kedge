//! Sends the messages that Windows sends for keys to a window with the editor, with several
//! keyboard layouts.
//!
//! The window is never shown, and it's on a desktop of its own. The layout only changes for the
//! thread of this test. On other computers than those of the CI, only layouts are tested that the
//! user has anyway, because loading one would add it to the list in the taskbar.

#[cfg(windows)]
#[path = "../examples/support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "keyboard/windows.rs"]
mod windows;

#[cfg(windows)]
fn main() {
    desktop::hide();
    windows::test();
}

#[cfg(not(windows))]
fn main() {}
