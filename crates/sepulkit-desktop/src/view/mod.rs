//! What the user sees.
//!
//! Everything in here runs on the UI thread, so nothing in here waits for a file, a process or a
//! host, and nothing takes longer because a chat is long.

use gpui_kit::{App, Window};

use crate::{
    settings::{Settings, TextSize},
    store::Store,
};

pub mod app;
pub mod artist;
pub mod automations;
pub mod autostart;
pub mod choices;
pub mod commands;
pub mod devices;
pub mod files;
pub mod first_run;
pub mod folder_picker;
pub mod frame;
pub mod hosts;
pub mod icon;
pub mod latest;
pub mod list;
pub mod look;
pub mod next;
pub mod notice;
pub mod pane;
pub mod preferences;
#[cfg(windows)]
mod rest;
pub mod sound;
pub mod sources;
mod squares;
pub mod start;
#[cfg(not(windows))]
#[path = "others.rs"]
pub mod system;
#[cfg(windows)]
pub mod system;
pub mod viewer;

#[cfg(not(windows))]
use system::rest;

impl gpui_kit::Global for Settings {}
impl gpui_kit::Global for Store {}

/// Whether somebody may be using this computer for something else in the meantime. Then nothing
/// touches the clipboard, there are no notifications and no sounds, no window comes to the front, and no
/// other program is started.
pub struct IsTest(pub bool);

impl gpui_kit::Global for IsTest {}

/// Takes the user to the window.
pub fn come_to_front(window: &Window, cx: &mut App) {
    #[cfg(windows)]
    if let Some(number) = system::number(window) {
        // Windows calls the window back at once.
        cx.spawn(async move |_| system::activate(number)).detach();
    }
    #[cfg(not(windows))]
    {
        // On macOS, that needs the whole app to come to the front.
        if cfg!(target_os = "macos") {
            cx.activate(true);
        }
        window.activate_window();
    }
}

/// Changes a setting, shows it at once, and saves it.
pub fn change_settings(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    let mut settings = cx.global::<Settings>().clone();
    change(&mut settings);
    if use_settings(settings, cx) {
        save_settings(cx);
    }
}

/// Returns whether they're different from those until now.
fn use_settings(settings: Settings, cx: &mut App) -> bool {
    if settings == *cx.global::<Settings>() {
        return false;
    }
    look::apply(&settings, cx.window_appearance(), cx);
    cx.set_global(settings);
    cx.refresh_windows();
    true
}

fn save_settings(cx: &App) {
    if let Some(store) = cx.try_global::<Store>() {
        store.save_settings(cx.global::<Settings>());
    }
}

/// The settings are in a dialog, and right there, users try these keys.
fn listen_for_text_sizes(cx: &mut App) {
    cx.on_action(|_: &commands::LargerText, cx| {
        change_settings(cx, |settings| {
            settings.text = settings.text.larger().unwrap_or(settings.text);
        });
    });
    cx.on_action(|_: &commands::SmallerText, cx| {
        change_settings(cx, |settings| {
            settings.text = settings.text.smaller().unwrap_or(settings.text);
        });
    });
    cx.on_action(|_: &commands::NormalText, cx| {
        change_settings(cx, |settings| settings.text = TextSize::default());
    });
}

/// Call this once, when the app starts. For `is_test`, see [`IsTest`].
pub fn init(settings: Settings, fonts: look::Fonts, is_test: bool, cx: &mut App) {
    cx.set_global(IsTest(is_test));
    look::prepare(fonts, &settings, cx);
    gpui_kit::init(cx);
    let system = cx.window_appearance();
    look::apply(&settings, system, cx);
    cx.set_global(settings);
    match is_test {
        true => sepulkit_editor::init_for_tests(cx),
        false => sepulkit_editor::init(cx),
    }
    sepulkit_transcript::view::init(cx);
    commands::bind(cx);
    listen_for_text_sizes(cx);
}
