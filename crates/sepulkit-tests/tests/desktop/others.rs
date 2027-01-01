//! The same as the hidden desktop of Windows for Linux and macOS, which don't have one. So the
//! window is on the screen, and these tests only run where nobody minds.

#[cfg(target_os = "linux")]
use std::{
    io::{BufRead as _, BufReader},
    process::{Child, Stdio},
};
use std::{path::Path, process::Command};

use gpui_kit::{App, Window};
use sepulkit_desktop::view::come_to_front;

#[cfg(target_os = "linux")]
use crate::rig::wait_until;

/// Whether the tests may run.
pub fn is_wanted() -> bool {
    std::env::var_os("SEPULKIT_WINDOWS").is_some()
}

pub fn assert_hidden() {}

/// A screen that nobody sees, with a window manager. Without that, no window would ever get the focus.
#[cfg(target_os = "linux")]
pub struct Screen {
    name: String,
    programs: [Child; 2],
}

#[cfg(target_os = "linux")]
impl Screen {
    pub fn new(_: u64) -> Self {
        let start = |command: &mut Command| {
            let started = command.stderr(Stdio::null()).spawn();
            started.unwrap_or_else(|error| panic!("{command:?}: {error}"))
        };
        // It looks for a free number, and says which one that is once it's ready.
        let mut server = Command::new("Xvfb");
        server.args(["-displayfd", "1", "-screen", "0", "1600x1200x24"]);
        let mut server = start(server.stdout(Stdio::piped()));
        let mut number = String::new();
        let mut said = BufReader::new(server.stdout.take().unwrap());
        said.read_line(&mut number).unwrap();
        let name = format!(":{}", number.trim());

        let folder = tempfile::tempdir().unwrap();
        let ready = folder.path().join("ready");
        let mut manager = Command::new("openbox");
        let then = format!("touch '{}'", ready.display());
        manager.args(["--startup", &then]).env("DISPLAY", &name);
        let manager = start(manager.stdout(Stdio::null()));
        wait_until("a window manager", || ready.exists());
        Self {
            name,
            programs: [manager, server],
        }
    }

    pub fn give_to(&self, command: &mut Command) {
        command.env("DISPLAY", &self.name);
    }
}

#[cfg(target_os = "linux")]
impl Drop for Screen {
    fn drop(&mut self) {
        for program in &mut self.programs {
            let _ = program.kill();
            let _ = program.wait();
        }
    }
}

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
