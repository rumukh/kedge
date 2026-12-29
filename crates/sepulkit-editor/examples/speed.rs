//! Measures how long a key press takes until the window is ready to be painted, in this editor and
//! in gpui-kit's text area:
//!
//! ```text
//! cargo run --release -p sepulkit-editor --example speed
//! ```
//!
//! The windows are on a desktop of their own that nobody sees. What Windows needs to put the picture
//! on a screen isn't part of the times.

#[cfg(windows)]
#[path = "support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "support/timing.rs"]
mod timing;

#[cfg(windows)]
fn main() {
    desktop::hide();
    timing::measure();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This needs a desktop that nobody sees, which only Windows has.");
}
