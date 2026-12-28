//! Themes of extensions: which one is on, and what becomes of it when its extension changes.

use std::time::Duration;

use gpui_kit::{
    Context, SharedString, Window,
    component::{ActiveTheme as _, WindowExt as _, button::Button, notification::Notification},
};
use kedge_link::extensions::{ListedStatus, Suggested, Theme, quoted};
use kedge_panels::{Extensions, News};
use kedge_transcript::safe;

use super::Frame;
use crate::{
    settings::{Appearance, ChosenTheme, Settings},
    view::change_settings,
};

/// How long the note about new colours stays.
const PATIENCE: Duration = Duration::from_secs(20);

/// There's only one note about colours at a time.
struct Note;

/// Shows a theme, also if the window was light before and this one is dark.
fn choose(settings: &mut Settings, extension: &str, theme: &Theme, is_dark: bool) {
    *settings.theme_mut(theme.dark) = Some(ChosenTheme {
        extension: extension.to_owned(),
        theme: theme.clone(),
        is_off: false,
    });
    if theme.dark != is_dark {
        settings.appearance = match theme.dark {
            true => Appearance::Dark,
            false => Appearance::Light,
        };
    }
}

/// A theme changes with its extension, and it's off as long as that is.
fn follow(settings: &mut Settings, extensions: &Extensions) {
    for is_dark in [false, true] {
        let slot = settings.theme_mut(is_dark);
        let Some(chosen) = slot else { continue };
        let Some(extension) = extensions.get(&chosen.extension) else {
            // It was removed. But maybe there's no list yet, or it can't be read right now.
            if extensions.is_known() {
                *slot = None;
            }
            continue;
        };
        let is_on = extension.status == ListedStatus::On && !extensions.is_safe();
        let mut themes = extension.manifest.themes.iter();
        let is_it = |theme: &&Theme| theme.name == chosen.theme.name && theme.dark == is_dark;
        let theme = themes.find(is_it).filter(|_| is_on);
        chosen.is_off = theme.is_none();
        if let Some(theme) = theme {
            chosen.theme.clone_from(theme);
        }
    }
}

impl Settings {
    /// Whether this theme is on where it can be.
    pub fn has_theme(&self, extension: &str, theme: &Theme) -> bool {
        let chosen = self.theme(theme.dark);
        chosen.is_some_and(|it| it.extension == extension && it.theme.name == theme.name)
    }
}

impl Frame {
    pub(super) fn follow_themes(&self, cx: &mut Context<Self>) {
        let mut settings = cx.global::<Settings>().clone();
        follow(&mut settings, self.known_extensions().read(cx));
        change_settings(cx, |old| *old = settings);
    }

    /// `None` stands for Kedge's own colours.
    pub(super) fn choose_theme(&self, theme: Option<(&str, &str)>, cx: &mut Context<Self>) {
        let is_dark = cx.theme().mode.is_dark();
        let Some((extension, name)) = theme else {
            return change_settings(cx, |settings| *settings.theme_mut(is_dark) = None);
        };
        let known = self.known_extensions().read(cx);
        if let Some(theme) = known.theme(extension, name).cloned() {
            change_settings(cx, |settings| choose(settings, extension, &theme, is_dark));
        }
    }

    pub(super) fn heard_of_extensions(
        &mut self,
        news: &News,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let News::Suggested(suggested) = news {
            self.suggest_theme(suggested, window, cx);
        }
    }

    /// An agent wants to show a theme. If that's the one that the user is working with, they see it
    /// at once and can take it back. Another one only offers it.
    fn suggest_theme(
        &mut self,
        suggested: &Suggested,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known = self.known_extensions().read(cx);
        let extension = suggested.extension.clone();
        let name = suggested.theme.as_deref().unwrap_or_default();
        let Some(theme) = known.theme(&extension, name).cloned() else {
            return;
        };
        let is_dark = cx.theme().mode.is_dark();
        let before = cx.global::<Settings>().clone();
        if before.has_theme(&extension, &theme) && theme.dark == is_dark {
            return;
        }
        let pane = self.pane().map(|pane| pane.read(cx));
        let is_here = pane.is_some_and(|pane| pane.key.session == suggested.session);
        if is_here {
            change_settings(cx, |settings| choose(settings, &extension, &theme, is_dark));
        }
        let title = quoted(&safe::line(&theme.title));
        let text: SharedString = match is_here {
            true => format!("The agent has switched to the theme {title}.").into(),
            false => format!("An agent has made the theme {title}.").into(),
        };
        let note = Notification::new()
            .id::<Note>()
            .message(text)
            .action(move |_, _, cx| {
                let (before, extension, theme) = (before.clone(), extension.clone(), theme.clone());
                let label = if is_here { "Undo" } else { "Use it" };
                Button::new("colours")
                    .outline()
                    .label(label)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        change_settings(cx, |settings| match is_here {
                            // Whatever else the user has set in the meantime stays.
                            true => {
                                settings.appearance = before.appearance;
                                settings.light_theme.clone_from(&before.light_theme);
                                settings.dark_theme.clone_from(&before.dark_theme);
                            }
                            false => choose(settings, &extension, &theme, is_dark),
                        });
                        note.dismiss(window, cx);
                    }))
            });
        window.push_notification(note, cx);
        self.paint_soon();
        cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = cx.update(|window, cx| window.remove_notification::<Note>(cx));
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(name: &str, dark: bool) -> Theme {
        Theme {
            name: name.into(),
            dark,
            ..Theme::default()
        }
    }

    #[test]
    fn a_theme_is_on_at_once_and_leaves_the_other_kind_alone() {
        let mut settings = Settings::default();
        choose(&mut settings, "day", &theme("paper", false), false);
        assert_eq!(settings.appearance, Appearance::System);
        choose(&mut settings, "night", &theme("ink", true), false);
        assert_eq!(settings.appearance, Appearance::Dark);
        assert!(settings.has_theme("day", &theme("paper", false)));
        assert!(settings.has_theme("night", &theme("ink", true)));
        assert!(!settings.has_theme("night", &theme("paper", true)));
        assert!(!settings.has_theme("day", &theme("ink", true)));
    }
}
