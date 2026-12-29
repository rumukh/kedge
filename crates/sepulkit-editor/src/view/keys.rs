//! The keys of the editor.
//!
//! GPUI takes letters from where they are on an American keyboard if the layout has other ones, so
//! Ctrl+Z also works where that key types я or ζ.

use gpui_kit::{Action, App, KeyBinding, actions};

use crate::{
    field::{Command, To},
    markdown::Style,
};

/// Everything that's not about the clipboard.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = sepulkit_editor, no_json)]
pub struct Run(pub Command);

actions!(
    sepulkit_editor,
    [
        Cut,
        Copy,
        Paste,
        /// Without formatting, and as text even if it's long.
        PastePlain,
    ]
);

/// Where these keys apply.
pub const CONTEXT: &str = "PromptEditor";

pub fn bind(cx: &mut App) {
    if cfg!(target_os = "macos") {
        bind_for_mac(cx);
    } else {
        bind_for_others(cx);
    }
    let moves = [
        ("left", "shift-left", To::Left),
        ("right", "shift-right", To::Right),
        ("up", "shift-up", To::Up),
        ("down", "shift-down", To::Down),
        ("home", "shift-home", To::RowStart),
        ("end", "shift-end", To::RowEnd),
        ("pageup", "shift-pageup", To::PageUp),
        ("pagedown", "shift-pagedown", To::PageDown),
    ];
    bind_moves(moves, cx);
    cx.bind_keys([
        run("enter", Command::Enter),
        run("shift-enter", Command::ShiftEnter),
        run("ctrl-enter", Command::Send),
        run("tab", Command::Tab),
        run("shift-tab", Command::ShiftTab),
        run("escape", Command::Escape),
        run("backspace", Command::DeleteBack),
        run("shift-backspace", Command::DeleteBack),
        run("delete", Command::DeleteForward),
    ]);
    cx.bind_keys([
        KeyBinding::new("shift-delete", Cut, Some(CONTEXT)),
        KeyBinding::new("ctrl-insert", Copy, Some(CONTEXT)),
        KeyBinding::new("shift-insert", Paste, Some(CONTEXT)),
    ]);
}

fn run(key: &'static str, command: Command) -> KeyBinding {
    KeyBinding::new(key, Run(command), Some(CONTEXT))
}

/// Each with a key to go there, and one that also selects what's in between.
fn bind_moves<const COUNT: usize>(moves: [(&'static str, &'static str, To); COUNT], cx: &mut App) {
    for (key, with_shift, to) in moves {
        cx.bind_keys([
            run(key, Command::Move(to)),
            run(with_shift, Command::Select(to)),
        ]);
    }
}

fn bind_for_mac(cx: &mut App) {
    let moves = [
        ("alt-left", "alt-shift-left", To::WordLeft),
        ("alt-right", "alt-shift-right", To::WordRight),
        ("alt-up", "alt-shift-up", To::ParagraphUp),
        ("alt-down", "alt-shift-down", To::ParagraphDown),
        ("cmd-left", "cmd-shift-left", To::RowStart),
        ("cmd-right", "cmd-shift-right", To::RowEnd),
        ("cmd-up", "cmd-shift-up", To::Start),
        ("cmd-down", "cmd-shift-down", To::End),
    ];
    bind_moves(moves, cx);
    cx.bind_keys([
        run("cmd-enter", Command::Send),
        run("alt-backspace", Command::DeleteWordBack),
        run("alt-delete", Command::DeleteWordForward),
        run("cmd-a", Command::SelectAll),
        run("cmd-z", Command::Undo),
        run("cmd-shift-z", Command::Redo),
        run("cmd-b", Command::Toggle(Style::STRONG)),
        run("cmd-i", Command::Toggle(Style::EMPHASIS)),
        run("cmd-e", Command::Toggle(Style::CODE)),
        run("cmd-shift-x", Command::Toggle(Style::STRIKETHROUGH)),
    ]);
    cx.bind_keys([
        KeyBinding::new("cmd-x", Cut, Some(CONTEXT)),
        KeyBinding::new("cmd-c", Copy, Some(CONTEXT)),
        KeyBinding::new("cmd-v", Paste, Some(CONTEXT)),
        KeyBinding::new("cmd-shift-v", PastePlain, Some(CONTEXT)),
    ]);
}

fn bind_for_others(cx: &mut App) {
    let moves = [
        ("ctrl-left", "ctrl-shift-left", To::WordLeft),
        ("ctrl-right", "ctrl-shift-right", To::WordRight),
        ("ctrl-up", "ctrl-shift-up", To::ParagraphUp),
        ("ctrl-down", "ctrl-shift-down", To::ParagraphDown),
        ("ctrl-home", "ctrl-shift-home", To::Start),
        ("ctrl-end", "ctrl-shift-end", To::End),
    ];
    bind_moves(moves, cx);
    cx.bind_keys([
        run("ctrl-backspace", Command::DeleteWordBack),
        run("ctrl-delete", Command::DeleteWordForward),
        run("ctrl-a", Command::SelectAll),
        run("ctrl-z", Command::Undo),
        run("ctrl-y", Command::Redo),
        run("ctrl-shift-z", Command::Redo),
        run("ctrl-b", Command::Toggle(Style::STRONG)),
        run("ctrl-i", Command::Toggle(Style::EMPHASIS)),
        run("ctrl-e", Command::Toggle(Style::CODE)),
        run("ctrl-shift-x", Command::Toggle(Style::STRIKETHROUGH)),
    ]);
    cx.bind_keys([
        KeyBinding::new("ctrl-x", Cut, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", Copy, Some(CONTEXT)),
        KeyBinding::new("ctrl-v", Paste, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-v", PastePlain, Some(CONTEXT)),
    ]);
}
