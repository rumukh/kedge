//! All commands and their keys in one list. Whoever forgets a key finds it here, and whoever
//! doesn't like keys can do without them.

use gpui_kit::{Context, Window};

use super::Frame;
use crate::view::{
    choices::Choice,
    commands::{COMMANDS, HINTS, describe, describe_hint},
};

impl Frame {
    pub(super) fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let commands = COMMANDS.iter().map(|command| Choice {
            label: command.name.into(),
            note: describe_all(command.keys).into(),
            group: command.group.into(),
            ..Choice::default()
        });
        let hints = HINTS.iter().map(|hint| Choice {
            label: hint.name.into(),
            note: describe_hint(hint).into(),
            group: hint.group.into(),
            ..Choice::default()
        });
        let all = commands.chain(hints).collect();
        let run = |_: &mut Self, index: usize, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(command) = COMMANDS.get(index) {
                window.dispatch_action((command.action)(), cx);
            }
        };
        self.pick("Find a command or a key", all, run, window, cx);
    }
}

fn describe_all(keys: &'static [&'static str]) -> String {
    let keys: Vec<String> = keys.iter().map(|keys| describe(keys)).collect();
    keys.join(" or ")
}
