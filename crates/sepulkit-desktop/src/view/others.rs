//! The same as `system` for Linux and macOS. The app is only a preview there, and most of what
//! `system` does is about Windows.

use std::{
    io,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

use gpui_kit::Window;

use crate::program::tell_launcher;

/// So the cursor blinks as in most programs, and stops after a while.
const BLINK: Duration = Duration::from_millis(530);
const LONGEST_BLINKING: Duration = Duration::from_secs(5);

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Nobody has found out yet how to ask for that here.
pub fn is_registered(_: &str) -> bool {
    false
}

pub fn caret() -> (Option<Duration>, Option<Duration>) {
    (Some(BLINK), Some(LONGEST_BLINKING))
}

/// Nobody has found out yet how to ask for that here either.
pub fn is_hidden() -> bool {
    false
}

/// It's on the terminal and in the log already.
pub fn show_problem(kind: &str, problem: &str, _: bool) {
    tell_launcher(&format!("{kind}{problem}"));
}

/// Says in the log how far the start is.
pub fn mark_start(step: &str) {
    let time = START.elapsed().as_secs_f64() * 1e3;
    tracing::debug!("start: {step} after {time:.0} ms");
}

/// Only remembers when the program was started.
pub fn warm_up() {
    LazyLock::force(&START);
}

pub fn raise_priority() {}

pub fn end_soon() {}

/// Only Windows has one. So nobody ever calls what needs it, and the window stays the version that it
/// is, see [`Changer`](super::next::Changer).
pub fn number(_: &Window) -> Option<isize> {
    None
}

pub fn set_program(_: isize, _: &str, _: &Path) -> io::Result<()> {
    Ok(())
}

pub fn is_minimized(_: isize) -> bool {
    false
}

pub fn is_in_front(_: isize) -> bool {
    false
}

/// Nobody has found out yet how to ask for that here. What happens in the window has to do.
pub fn quiet_for() -> Option<Duration> {
    None
}

pub fn let_come_to_front(_: u32) {}

pub fn activate(_: isize) {}

pub fn set_animated(_: isize, _: bool) {}

pub fn set_cloaked(_: isize, _: bool) {}

pub fn other_desktop(_: isize) -> Option<()> {
    None
}

pub fn move_to_desktop(_: isize, (): &()) -> io::Result<()> {
    Ok(())
}

pub fn usual_area(_: isize) -> [i32; 4] {
    [0; 4]
}

pub fn set_usual_area(_: isize, _: [i32; 4]) {}

pub fn show_behind(_: isize, _: isize) {}

pub fn show_like(_: isize, _: isize) -> bool {
    false
}

/// Only GPUI's part for Windows needs help with this.
pub struct Painter;

impl Painter {
    pub fn of(_: &Window) -> Option<Self> {
        None
    }

    pub fn paint_soon(&self) {}
}

/// GPUI's parts for these systems rest by themselves.
pub mod rest {
    use gpui_kit::Window;

    pub fn wake() {}

    pub fn install() {}

    pub fn watch(_: &Window) {}
}
