//! All commands and their keys in one list. Whoever forgets a key finds it here, and whoever
//! doesn't like keys can do without them.

use gpui_kit::{App, Context, SharedString, Window, component::ActiveTheme as _};
use sepulkit_panels::{
    Extensions, PanelName,
    keys::{self, Keyed},
};
use sepulkit_transcript::{safe, view::Scope};

use super::{Frame, themes::offered};
use crate::{
    settings::{ChosenTheme, Settings},
    view::{
        choices::Choice,
        commands::{
            ALLOW_ALL_RUNS, ASK_IN_ALL_RUNS, AllowAll, AskAgain, COMMANDS, Command, HINTS,
            SEND_NOW, SendLater, describe, describe_hint,
        },
    },
    work::When,
};

/// What an extension adds to the list.
enum Added {
    Command {
        extension: String,
        command: String,
    },
    Panel(PanelName),
    /// `None` stands for Sepulkit's own colours.
    Theme(Option<ChosenTheme>),
}

impl Frame {
    pub(super) fn show_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane().map(|pane| pane.read(cx));
        let sends_later = pane.is_none_or(|pane| pane.when_of_enter(cx) == When::Now);
        let is_for_all_runs = pane.is_some_and(|pane| pane.scope(cx) == Scope::AllRuns);
        let name = |command: &Command| match (command.action)() {
            it if it.partial_eq(&SendLater) && !sends_later => SEND_NOW,
            it if it.partial_eq(&AllowAll) && is_for_all_runs => ALLOW_ALL_RUNS,
            it if it.partial_eq(&AskAgain) && is_for_all_runs => ASK_IN_ALL_RUNS,
            _ => command.name,
        };
        let commands = COMMANDS.iter().map(|command| Choice {
            label: name(command).into(),
            words: command.words.into(),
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
        let themes = self.themes(cx);
        let (added, theirs): (Vec<Added>, Vec<Choice>) = theirs.into_iter().chain(themes).unzip();
        let all = commands.chain(theirs).chain(hints).collect();
        let run =
            move |this: &mut Self, index: usize, window: &mut Window, cx: &mut Context<Self>| {
                if let Some(command) = COMMANDS.get(index) {
                    let action = (command.action)();
                    if action.partial_eq(&AllowAll) {
                        // This list may have been above the question, so its buttons wouldn't count.
                        return this.with_pane(cx, |pane, cx| pane.allow_all(true, cx));
                    }
                    return window.dispatch_action(action, cx);
                }
                match added.get(index - COMMANDS.len()) {
                    Some(Added::Command { extension, command }) => {
                        this.run_command(extension, command, window, cx);
                    }
                    Some(Added::Panel(name)) => this.open_panel(name.clone(), window, cx),
                    Some(Added::Theme(theme)) => this.choose_theme(theme.clone(), cx),
                    None => {}
                }
            };
        self.pick("Find a command or a key", all, run, window, cx);
    }

    /// Nothing if there's no choice.
    fn themes(&self, cx: &App) -> Vec<(Added, Choice)> {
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
        for theme in offered(self.known_extensions(), cx) {
            let kind = if theme.theme.dark { "Dark" } else { "Light" };
            let on = self.hosts.read(cx).get(&theme.host).on();
            let detail = format!("{kind} theme of the extension {}{on}", theme.extension);
            let is_on = theme.theme.dark == is_dark && settings.has_theme(&theme);
            is_any_on |= is_on;
            let choice = choice(safe::line(&theme.theme.title), detail, is_on);
            all.push((Added::Theme(Some(theme)), choice));
        }
        if !all.is_empty() {
            let own = choice("Sepulkit".into(), "The usual theme".into(), !is_any_on);
            all.insert(0, (Added::Theme(None), own));
        }
        all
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

fn describe_all(keys: &'static [&'static str]) -> String {
    let keys: Vec<String> = keys.iter().map(|keys| describe(keys)).collect();
    keys.join(" or ")
}
