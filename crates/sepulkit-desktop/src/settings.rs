//! What the user has set.
//!
//! There are few settings on purpose. Whatever the app can find out by itself, or do right for
//! everybody, isn't one.

use sepulkit_link::extensions::Theme;
use serde::{Deserialize, Serialize};

use crate::key::HostId;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    pub text: TextSize,
    /// Whether Enter starts a new line. Then Shift+Enter and Ctrl+Enter send.
    pub enter_is_new_line: bool,
    /// Themes of extensions. Each of them only takes the place of Sepulkit's own one of its kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light_theme: Option<ChosenTheme>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark_theme: Option<ChosenTheme>,
    /// The window shows nothing of extensions.
    #[serde(skip_serializing_if = "is_false")]
    pub safe_mode: bool,
}

/// Its colours are here, too. Otherwise, the window would have others until the host is there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChosenTheme {
    /// Where its extension is.
    #[serde(skip_serializing_if = "HostId::is_here")]
    pub host: HostId,
    pub extension: String,
    pub theme: Theme,
    /// The extension is switched off at the moment.
    #[serde(skip_serializing_if = "is_false")]
    pub is_off: bool,
}

impl ChosenTheme {
    /// It stays the same in other versions of its extension.
    pub fn name(&self) -> (&HostId, &str, &str, bool) {
        let Theme { name, dark, .. } = &self.theme;
        (&self.host, &self.extension, name, *dark)
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Settings {
    pub fn theme(&self, is_dark: bool) -> Option<&ChosenTheme> {
        let theme = if is_dark {
            &self.dark_theme
        } else {
            &self.light_theme
        };
        theme.as_ref()
    }

    /// Whether this theme is on where it can be.
    pub fn has_theme(&self, theme: &ChosenTheme) -> bool {
        let chosen = self.theme(theme.theme.dark);
        chosen.is_some_and(|chosen| chosen.name() == theme.name())
    }

    pub fn theme_mut(&mut self, is_dark: bool) -> &mut Option<ChosenTheme> {
        match is_dark {
            true => &mut self.dark_theme,
            false => &mut self.light_theme,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Light,
    Dark,
    /// As Windows is. Also stands for anything that only a newer version knows.
    #[default]
    #[serde(other)]
    System,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    Small,
    Medium,
    Large,
    Huge,
    #[default]
    #[serde(other)]
    Normal,
}

impl TextSize {
    pub const ALL: [Self; 5] = [
        Self::Small,
        Self::Normal,
        Self::Medium,
        Self::Large,
        Self::Huge,
    ];

    pub fn pixels(self) -> f32 {
        match self {
            Self::Small => 13.0,
            Self::Normal => 14.0,
            Self::Medium => 15.0,
            Self::Large => 16.5,
            Self::Huge => 19.0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Normal => "Normal",
            Self::Medium => "Medium",
            Self::Large => "Large",
            Self::Huge => "Very large",
        }
    }

    pub fn larger(self) -> Option<Self> {
        let mut sizes = Self::ALL.into_iter();
        sizes.find(|size| size.pixels() > self.pixels())
    }

    pub fn smaller(self) -> Option<Self> {
        let mut sizes = Self::ALL.into_iter().rev();
        sizes.find(|size| size.pixels() < self.pixels())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_grows_and_shrinks_in_steps() {
        let larger = std::iter::successors(Some(TextSize::Small), |size| size.larger());
        assert_eq!(larger.collect::<Vec<_>>(), TextSize::ALL);
        assert_eq!(TextSize::Normal.smaller(), Some(TextSize::Small));
        assert_eq!(TextSize::Small.smaller(), None);
    }

    #[test]
    fn what_a_newer_version_has_saved_does_no_harm() {
        let saved = r#"{ "text": "tiny", "enter_is_new_line": true, "new": [1] }"#;
        let settings: Settings = serde_json::from_str(saved).unwrap();
        let expected = Settings {
            enter_is_new_line: true,
            ..Settings::default()
        };
        assert_eq!(settings, expected);
        let saved = serde_json::to_string(&settings).unwrap();
        let expected = r#"{"appearance":"system","text":"normal","enter_is_new_line":true}"#;
        assert_eq!(saved, expected);
    }
}
