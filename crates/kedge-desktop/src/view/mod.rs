//! What the user sees.
//!
//! Everything in here runs on the UI thread, so nothing in here waits for a file, a process or a
//! host, and nothing takes longer because a chat is long.

use std::{cell::Cell, path::PathBuf, rc::Rc};

use gpui_kit::{App, PathPromptOptions};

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
pub mod next;
pub mod notice;
pub mod pane;
pub mod preferences;
mod rest;
pub mod start;
pub mod system;

impl gpui_kit::Global for Settings {}
impl gpui_kit::Global for Store {}

/// Whether somebody may be using this computer for something else in the meantime. Then nothing
/// touches the clipboard, there are no notifications, and no window comes to the front.
pub struct IsTest(pub bool);

impl gpui_kit::Global for IsTest {}

/// How many windows of Windows are open in which the user chooses files or folders. They'd be gone
/// with the window of the app.
#[derive(Default)]
struct Choosing(Rc<Cell<usize>>);

impl gpui_kit::Global for Choosing {}

/// One of them.
struct Choice(Rc<Cell<usize>>);

impl Drop for Choice {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn is_choosing(cx: &App) -> bool {
    let choosing = cx.try_global::<Choosing>();
    choosing.is_some_and(|choosing| choosing.0.get() > 0)
}

/// Lets the user choose files or folders. `None` if they don't want any.
fn choose(
    options: PathPromptOptions,
    cx: &mut App,
) -> impl Future<Output = Option<Vec<PathBuf>>> + use<> {
    let count = cx.default_global::<Choosing>().0.clone();
    count.set(count.get() + 1);
    let choice = Choice(count);
    let paths = cx.prompt_for_paths(options);
    async move {
        let paths = paths.await;
        drop(choice);
        paths.ok()?.ok()?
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

/// Call this once, when the app starts. For `is_test`, see [`IsTest`].
pub fn init(settings: Settings, fonts: look::Fonts, is_test: bool, cx: &mut App) {
    cx.set_global(IsTest(is_test));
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
