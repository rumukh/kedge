//! Copies and pastes with the real clipboard.
//!
//! Only on the computers of the CI, because everywhere else the clipboard belongs to somebody.

#[cfg(windows)]
#[path = "clipboard/content.rs"]
mod content;
#[cfg(windows)]
#[path = "../examples/support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "support/window.rs"]
mod window;

#[cfg(windows)]
fn main() {
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        println!("skipped, because this would change the clipboard of whoever works here");
        return;
    }
    desktop::hide_with_clipboard();
    window::run(sepulkit_editor::init, content::test);
}

#[cfg(not(windows))]
fn main() {}
