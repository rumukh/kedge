//! What the user sees.
//!
//! Everything in here runs on the UI thread, so nothing in here waits for a file, a process or a
//! host, and nothing takes longer because a chat is long.

use gpui_kit::App;

use crate::{settings::Settings, store::Store};

pub mod app;
pub mod choices;
pub mod commands;
pub mod files;
pub mod frame;
pub mod hosts;
pub mod icon;
pub mod list;
pub mod look;
pub mod notice;
pub mod pane;
pub mod start;
pub mod system;

impl gpui_kit::Global for Settings {}
impl gpui_kit::Global for Store {}

/// Call this once, when the app starts. `is_test` keeps it away from the clipboard of whoever is
/// using the computer.
pub fn init(settings: Settings, fonts: look::Fonts, is_test: bool, cx: &mut App) {
    look::prepare(fonts, &settings, cx);
    gpui_kit::init(cx);
    let system = cx.window_appearance();
    look::apply(&settings, system, cx);
    cx.set_global(settings);
    match is_test {
        true => kedge_editor::init_for_tests(cx),
        false => kedge_editor::init(cx),
    }
    kedge_transcript::view::init(cx);
    commands::bind(cx);
}
