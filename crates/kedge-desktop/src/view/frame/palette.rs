//! All commands and their keys in one list. Whoever forgets a key finds it here, and whoever
//! doesn't like keys can do without them.

use gpui_kit::{App, Context, Window};
use kedge_panels::{Extensions, PanelName, keys};
use kedge_transcript::safe;

use super::Frame;
use crate::view::{
    choices::Choice,
    commands::{COMMANDS, HINTS, describe},
};

/// What an extension adds to the list.
enum Added {
    Command { extension: String, command: String },
    Panel(PanelName),
}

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
            note: hint.keys.into(),
            group: hint.group.into(),
            ..Choice::default()
        });
        let (added, theirs): (Vec<Added>, Vec<Choice>) =
            added(self.known_extensions().read(cx), cx)
                .into_iter()
                .unzip();
        let all = commands.chain(theirs).chain(hints).collect();
        let run =
            move |this: &mut Self, index: usize, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(command) = COMMANDS.get(index) {
                    return window.dispatch_action((command.action)(), cx);
                }
                match added.get(index - COMMANDS.len()) {
                    Some(Added::Command { extension, command }) => {
                        this.run_command(extension, command, window, cx);
                    }
                    Some(Added::Panel(name)) => this.open_panel(name.clone(), window, cx),
                    None => {}
                }
            };
        self.pick("Find a command or a key", all, run, window, cx);
    }
}

/// The commands and panels of each extension.
fn added(extensions: &Extensions, cx: &App) -> Vec<(Added, Choice)> {
    let mut all = Vec::new();
    for (extension, command) in extensions.commands() {
        let choice = Choice {
            label: safe::line(&command.title).into(),
            detail: format!("/{extension}.{}", command.name).into(),
            note: keys::describe(extensions, extension, command, cx)
                .unwrap_or_default()
                .into(),
            group: format!("The extension {extension}").into(),
            ..Choice::default()
        };
        let command = Added::Command {
            extension: extension.to_owned(),
            command: command.name.clone(),
        };
        all.push((command, choice));
    }
    for name in extensions.panels() {
        let title = extensions.title(&name).unwrap_or_default();
        let choice = Choice {
            label: format!("Open {title}").into(),
            group: format!("The extension {}", name.extension).into(),
            ..Choice::default()
        };
        all.push((Added::Panel(name), choice));
    }
    // Those of one extension belong together, but nothing else changes its place.
    all.sort_by(|(_, one), (_, other)| one.group.cmp(&other.group));
    all
}

fn describe_all(keys: &'static [&'static str]) -> String {
    let keys: Vec<String> = keys.iter().map(|keys| describe(keys)).collect();
    keys.join(" or ")
}
