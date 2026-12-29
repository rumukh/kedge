//! Draws the whole window with made-up sessions into image files, so that people and agents can
//! look at it without a window on the screen:
//!
//! ```text
//! cargo run -p sepulkit-desktop --example desktop-pictures -- target/pictures
//! ```
//!
//! With a second word, it only draws the pictures with that in their names. It needs a desktop that
//! nobody sees, so it only works on Windows.

#[cfg(windows)]
#[path = "../../sepulkit-editor/examples/support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "../../sepulkit-transcript/examples/sample/mod.rs"]
mod sample;
#[cfg(windows)]
#[path = "support/scenes.rs"]
mod scenes;
#[cfg(windows)]
#[path = "support/world.rs"]
mod world;

#[cfg(windows)]
fn main() {
    desktop::hide();
    let folder = std::env::args()
        .nth(1)
        .expect("the folder for the pictures");
    let only = std::env::args().nth(2);
    scenes::draw(folder.into(), only);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This only works on Windows.");
}
