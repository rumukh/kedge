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
#[path = "keyboard/keys.rs"]
mod keys;
#[cfg(windows)]
#[path = "support/window.rs"]
mod window;

#[cfg(windows)]
fn main() {
    desktop::hide();
    window::run(sepulkit_editor::init_for_tests, keys::test);
}

#[cfg(not(windows))]
fn main() {}
