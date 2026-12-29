//! The same as the hidden desktop of Windows for Linux and macOS, which don't have one. So the
//! window is on the screen, and these tests only run where nobody minds.

use std::{path::Path, process::Command};

use gpui_kit::{App, Window};
use sepulkit_desktop::view::come_to_front;

/// Whether the tests may run.
pub fn is_wanted() -> bool {
    std::env::var_os("SEPULKIT_WINDOWS").is_some()
}

pub fn assert_hidden() {}

pub fn activate(window: &Window, cx: &mut App) {
    come_to_front(window, cx);
}

/// The whole screen, because GPUI can't draw into a picture here. Linux needs ImageMagick for it.
pub fn picture(path: &Path) {
    let mut command = match cfg!(target_os = "macos") {
        true => Command::new("screencapture"),
        false => Command::new("import"),
    };
    match cfg!(target_os = "macos") {
        true => command.arg("-x"),
        false => command.args(["-window", "root"]),
    };
    if !command.arg(path).status().is_ok_and(|end| end.success()) {
        eprintln!("there's no picture {}", path.display());
    }
}
