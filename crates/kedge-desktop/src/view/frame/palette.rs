//! All commands and their keys in one list. Whoever forgets a key finds it here, and whoever
//! doesn't like keys can do without them.

use gpui_kit::{App, Context, SharedString, Window, component::ActiveTheme as _};
use kedge_panels::{
    Extensions, PanelName,
    keys::{self, Keyed},
};
use kedge_transcript::safe;

use super::Frame;
use crate::{
    settings::Settings,
    view::{
        choices::Choice,
        commands::{COMMANDS, HINTS, describe, describe_hint},
    },
};

/// What an extension adds to the list.
enum Added {
    Command {
        extension: String,
        command: String,
    },
    Panel(PanelName),
    /// By its extension and its own name. `None` stands for Kedge's own colours.
    Theme(Option<(String, String)>),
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
            note: describe_hint(hint).into(),
            group: hint.group.into(),
            ..Choice::default()
        });
        let shown = self.shown_extensions(cx).map(|known| known.read(cx));
        let theirs = shown.map_or_else(Vec::new, |known| added(known, cx));
        let themes = themes(self.own_extensions().read(cx), cx);
        let (added, theirs): (Vec<Added>, Vec<Choice>) = theirs.into_iter().chain(themes).unzip();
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
                    Some(Added::Theme(theme)) => {
                        let theme = theme.as_ref();
                        let theme = theme.map(|(extension, name)| (&**extension, &**name));
                        this.choose_theme(theme, cx);
                    }
                    None => {}
                }
            };
        self.pick("Find a command or a key", all, run, window, cx);
    }
}

/// The commands and panels of each extension.
fn added(extensions: &Extensions, cx: &App) -> Vec<(Added, Choice)> {
    let mut all = Vec::new();
    let key = |keyed: Keyed<'_>| {
        let key = keys::describe(extensions, keyed, cx);
        SharedString::from(key.unwrap_or_default())
    };
    for (extension, command) in extensions.commands() {
        let choice = Choice {
            label: safe::line(&command.title).into(),
            detail: format!("/{extension}.{}", command.name).into(),
            note: key(Keyed::Command(extension, &command.name)),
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
            note: key(Keyed::Panel(&name.extension, &name.panel)),
            group: format!("The extension {}", name.extension).into(),
            ..Choice::default()
        };
        all.push((Added::Panel(name), choice));
    }
    // Those of one extension belong together, but nothing else changes its place.
    all.sort_by(|(_, one), (_, other)| one.group.cmp(&other.group));
    all
}

/// Nothing if there's no choice.
fn themes(extensions: &Extensions, cx: &App) -> Vec<(Added, Choice)> {
    let settings = cx.global::<Settings>();
    let is_dark = cx.theme().mode.is_dark();
    let mut is_any_on = false;
    let choice = |label: String, detail: String, is_on: bool| Choice {
        label: label.into(),
        detail: detail.into(),
        note: if is_on { "On" } else { "" }.into(),
        group: "Colours".into(),
        ..Choice::default()
    };
    let mut all = Vec::new();
    for (extension, theme) in extensions.themes() {
        let kind = if theme.dark { "Dark" } else { "Light" };
        let detail = format!("{kind} theme of the extension {extension}");
        let is_on = theme.dark == is_dark && settings.has_theme(extension, theme);
        is_any_on |= is_on;
        let name = (extension.to_owned(), theme.name.clone());
        let choice = choice(safe::line(&theme.title), detail, is_on);
        all.push((Added::Theme(Some(name)), choice));
    }
    if !all.is_empty() {
        let own = choice("Kedge".into(), "The usual theme".into(), !is_any_on);
        all.insert(0, (Added::Theme(None), own));
    }
    all
}

fn describe_all(keys: &'static [&'static str]) -> String {
    let keys: Vec<String> = keys.iter().map(|keys| describe(keys)).collect();
    keys.join(" or ")
}
