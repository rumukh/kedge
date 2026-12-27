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
#[action(namespace = kedge_editor, no_json)]
pub struct Run(pub Command);

actions!(
    kedge_editor,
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
    let run = |key: &'static str, command| KeyBinding::new(key, Run(command), Some(CONTEXT));
    let moves = [
        ("left", "shift-left", To::Left),
        ("right", "shift-right", To::Right),
        ("up", "shift-up", To::Up),
        ("down", "shift-down", To::Down),
        ("home", "shift-home", To::RowStart),
        ("end", "shift-end", To::RowEnd),
        ("pageup", "shift-pageup", To::PageUp),
        ("pagedown", "shift-pagedown", To::PageDown),
        ("ctrl-left", "ctrl-shift-left", To::WordLeft),
        ("ctrl-right", "ctrl-shift-right", To::WordRight),
        ("ctrl-up", "ctrl-shift-up", To::ParagraphUp),
        ("ctrl-down", "ctrl-shift-down", To::ParagraphDown),
        ("ctrl-home", "ctrl-shift-home", To::Start),
        ("ctrl-end", "ctrl-shift-end", To::End),
    ];
    for (key, with_shift, to) in moves {
        let keys = [
            run(key, Command::Move(to)),
            run(with_shift, Command::Select(to)),
        ];
        cx.bind_keys(keys);
    }
    cx.bind_keys([
        run("enter", Command::Enter),
        run("shift-enter", Command::ShiftEnter),
        run("ctrl-enter", Command::Send),
        run("tab", Command::Tab),
        run("shift-tab", Command::ShiftTab),
        run("escape", Command::Escape),
        run("backspace", Command::DeleteBack),
        run("shift-backspace", Command::DeleteBack),
        run("ctrl-backspace", Command::DeleteWordBack),
        run("delete", Command::DeleteForward),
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
        KeyBinding::new("shift-delete", Cut, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", Copy, Some(CONTEXT)),
        KeyBinding::new("ctrl-insert", Copy, Some(CONTEXT)),
        KeyBinding::new("ctrl-v", Paste, Some(CONTEXT)),
        KeyBinding::new("shift-insert", Paste, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-v", PastePlain, Some(CONTEXT)),
    ]);
}
