//! Draws the editor into image files, so that people and agents can look at it without a window on
//! the screen:
//!
//! ```text
//! cargo run -p sepulkit-editor --example pictures -- target/pictures
//! ```

#[cfg(windows)]
#[path = "support/desktop.rs"]
mod desktop;
#[cfg(windows)]
#[path = "support/scenes.rs"]
mod scenes;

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
    eprintln!("This needs a desktop that nobody sees, which only Windows has.");
}
