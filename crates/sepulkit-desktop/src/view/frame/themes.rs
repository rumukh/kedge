//! Themes of extensions: which one is on, and what becomes of it when its extension changes.

use std::{rc::Rc, time::Duration};

use gpui_kit::{
    App, Context, Entity, SharedString, Window,
    component::{ActiveTheme as _, WindowExt as _, button::Button, notification::Notification},
};
use sepulkit_link::extensions::{ListedStatus, Suggested, Theme, quoted};
use sepulkit_panels::Extensions;
use sepulkit_transcript::safe;

use super::Frame;
use crate::{
    key::HostId,
    settings::{Appearance, ChosenTheme, Settings},
    view::change_settings,
};

/// How long the note about new colours stays.
const PATIENCE: Duration = Duration::from_secs(20);

/// There's only one note about colours at a time.
struct Note;

/// All themes that the user can choose.
pub fn offered(known: &[(HostId, Entity<Extensions>)], cx: &App) -> Vec<ChosenTheme> {
    let themes = known.iter().flat_map(|(host, known)| {
        let themes = known.read(cx).themes();
        themes.map(move |(extension, theme)| ChosenTheme {
            host: host.clone(),
            extension: extension.to_owned(),
            theme: theme.clone(),
            is_off: false,
        })
    });
    themes.collect()
}

/// Shows a theme, also if the window was light before and this one is dark.
fn choose(settings: &mut Settings, theme: ChosenTheme, is_dark: bool) {
    let is_for_dark = theme.theme.dark;
    if is_for_dark != is_dark {
        settings.appearance = match is_for_dark {
            true => Appearance::Dark,
            false => Appearance::Light,
        };
    }
    *settings.theme_mut(is_for_dark) = Some(theme);
}

/// Undoes what [`choose`] has done. `before` and `after` are the settings from back then. Whatever
/// the user has changed since stays.
fn take_back(settings: &mut Settings, before: &Settings, after: &Settings) {
    if settings.appearance == after.appearance {
        settings.appearance = before.appearance;
    }
    for is_dark in [false, true] {
        let all = [&*settings, before, after];
        let [now, old, new] = all.map(|it| it.theme(is_dark).map(ChosenTheme::name));
        if now == new && old != new {
            let theme = before.theme(is_dark).cloned();
            *settings.theme_mut(is_dark) = theme;
        }
    }
}

/// A theme changes with its extension, and it's off as long as that is. These are the ones of a
/// `host`.
fn follow(settings: &mut Settings, host: &HostId, extensions: &Extensions) {
    for is_dark in [false, true] {
        let slot = settings.theme_mut(is_dark);
        let Some(chosen) = slot.as_mut().filter(|chosen| chosen.host == *host) else {
            continue;
        };
        let Some(extension) = extensions.get(&chosen.extension) else {
            // It was removed. But maybe there's no list yet, or it can't be read right now.
            if extensions.is_known() {
                *slot = None;
            }
            continue;
        };
        let is_on = extension.status == ListedStatus::On;
        let mut themes = extension.manifest.themes.iter();
        let is_it = |theme: &&Theme| theme.name == chosen.theme.name && theme.dark == is_dark;
        let theme = themes.find(is_it).filter(|_| is_on);
        chosen.is_off = theme.is_none();
        if let Some(theme) = theme {
            chosen.theme.clone_from(theme);
        }
    }
}

impl Frame {
    pub(super) fn follow_themes(&self, cx: &mut Context<Self>) {
        let mut settings = cx.global::<Settings>().clone();
        for (host, known) in self.known_extensions() {
            follow(&mut settings, host, known.read(cx));
        }
        change_settings(cx, |old| *old = settings);
    }

    /// `None` stands for Sepulkit's own colours.
    pub(super) fn choose_theme(&self, theme: Option<ChosenTheme>, cx: &mut Context<Self>) {
        let is_dark = cx.theme().mode.is_dark();
        change_settings(cx, |settings| match theme {
            Some(theme) => choose(settings, theme, is_dark),
            None => *settings.theme_mut(is_dark) = None,
        });
        // It could be different by now, or gone.
        self.follow_themes(cx);
    }

    /// An agent wants to show a theme. If that's the one that the user is working with, they see it
    /// at once and can take it back. Another one only offers it.
    pub(super) fn suggest_theme(
        &mut self,
        host: &HostId,
        suggested: &Suggested,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut offered = offered(self.known_extensions(), cx).into_iter();
        let theme = offered.find(|it| {
            let is_from_there = it.host == *host && it.extension == suggested.extension;
            is_from_there && Some(&it.theme.name) == suggested.theme.as_ref()
        });
        let Some(theme) = theme else { return };
        let is_dark = cx.theme().mode.is_dark();
        let before = cx.global::<Settings>().clone();
        if before.has_theme(&theme) && theme.theme.dark == is_dark {
            return;
        }
        let pane = self.pane().map(|pane| pane.read(cx));
        let is_here = pane.is_some_and(|pane| pane.key.session == suggested.session);
        if is_here {
            change_settings(cx, |settings| choose(settings, theme.clone(), is_dark));
        }
        let after = cx.global::<Settings>().clone();
        let title = quoted(&safe::line(&theme.theme.title));
        let text: SharedString = match is_here {
            true => format!("The agent has switched to the theme {title}.").into(),
            false => format!("An agent has made the theme {title}.").into(),
        };
        let this = cx.weak_entity();
        // The user may click when much has changed.
        let act = Rc::new(move |cx: &mut App| {
            let _ = this.update(cx, |this, cx| match is_here {
                true => {
                    change_settings(cx, |settings| take_back(settings, &before, &after));
                    this.follow_themes(cx);
                }
                false => this.choose_theme(Some(theme.clone()), cx),
            });
        });
        let note = Notification::new()
            .id::<Note>()
            .message(text)
            .action(move |_, _, cx| {
                let act = act.clone();
                let label = if is_here { "Undo" } else { "Use it" };
                Button::new("colours")
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        act(cx);
                        note.dismiss(window, cx);
                    }))
            });
        window.push_notification(note, cx);
        self.paint_soon();
        // The one before doesn't count any more.
        self.extending.colours = cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = cx.update(|window, cx| window.remove_notification::<Note>(cx));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(extension: &str, name: &str, dark: bool) -> ChosenTheme {
        ChosenTheme {
            extension: extension.into(),
            theme: Theme {
                name: name.into(),
                dark,
                ..Theme::default()
            },
            ..ChosenTheme::default()
        }
    }

    #[test]
    fn a_theme_is_on_at_once_and_leaves_the_other_kind_alone() {
        let mut settings = Settings::default();
        choose(&mut settings, theme("day", "paper", false), false);
        assert_eq!(settings.appearance, Appearance::System);
        choose(&mut settings, theme("night", "ink", true), false);
        assert_eq!(settings.appearance, Appearance::Dark);
        assert!(settings.has_theme(&theme("day", "paper", false)));
        assert!(settings.has_theme(&theme("night", "ink", true)));
        assert!(!settings.has_theme(&theme("night", "paper", true)));
        assert!(!settings.has_theme(&theme("day", "ink", true)));
        let elsewhere = ChosenTheme {
            host: HostId::nobody(),
            ..theme("night", "ink", true)
        };
        assert!(!settings.has_theme(&elsewhere));
    }

    #[test]
    fn undo_only_takes_back_what_the_agent_has_changed() {
        let mut before = Settings::default();
        choose(&mut before, theme("old", "paper", false), false);
        let mut after = before.clone();
        choose(&mut after, theme("new", "sand", false), false);
        choose(&mut after, theme("new", "ink", true), false);

        let mut settings = after.clone();
        take_back(&mut settings, &before, &after);
        assert_eq!(settings, before);

        // In the meantime, the user has chosen other dark colours and a larger text.
        let mut settings = after.clone();
        choose(&mut settings, theme("mine", "night", true), true);
        settings.text = crate::settings::TextSize::Large;
        take_back(&mut settings, &before, &after);
        assert!(settings.has_theme(&theme("old", "paper", false)));
        assert!(settings.has_theme(&theme("mine", "night", true)));
        assert_eq!(settings.text, crate::settings::TextSize::Large);
    }
}
