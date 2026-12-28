//! The same as `system` for Linux and macOS. The app is only a preview there, and most of what
//! `system` does is about Windows.

use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

use gpui_kit::Window;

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

/// It's on the terminal and in the log already.
pub fn show_problem(_: &str) {}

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
