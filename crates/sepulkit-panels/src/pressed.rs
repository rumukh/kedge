//! What extensions call the keys.

use gpui_kit::Keystroke;

/// A key that an extension may hear of. It has the same name as in a browser, because everybody who
/// writes extensions knows those.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pressed {
    /// On a keyboard with other letters, such as a Cyrillic one, it's the Latin letter at its place.
    pub name: String,
    /// What it writes, if that's something else.
    pub typed: Option<String>,
}

impl Pressed {
    /// `None` for those that Sepulkit needs itself, and for all with Ctrl or Alt.
    pub fn read(key: &Keystroke) -> Option<Self> {
        let modifiers = key.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform || modifiers.function {
            return None;
        }
        let name = match key.key.as_str() {
            "up" => "ArrowUp",
            "down" => "ArrowDown",
            "left" => "ArrowLeft",
            "right" => "ArrowRight",
            "enter" => "Enter",
            "space" => " ",
            "backspace" => "Backspace",
            "delete" => "Delete",
            name => {
                let mut chars = name.chars();
                chars.next().filter(|_| chars.next().is_none())?;
                return Some(Self::letter(name, key));
            }
        };
        Some(Self {
            name: name.into(),
            typed: None,
        })
    }

    fn letter(name: &str, key: &Keystroke) -> Self {
        let is_text = |text: &&str| !text.is_empty() && !text.chars().any(char::is_control);
        let typed = key.key_char.as_deref().filter(is_text);
        let name = match typed {
            Some(typed) if typed.is_ascii() => typed.to_owned(),
            _ if key.modifiers.shift => name.to_uppercase(),
            _ => name.to_owned(),
        };
        let typed = typed.filter(|typed| *typed != name);
        Self {
            typed: typed.map(Into::into),
            name,
        }
    }

    /// How many rows down and columns to the right an arrow leads.
    pub fn step(&self) -> Option<(i32, i32)> {
        match self.name.as_str() {
            "ArrowUp" => Some((-1, 0)),
            "ArrowDown" => Some((1, 0)),
            "ArrowLeft" => Some((0, -1)),
            "ArrowRight" => Some((0, 1)),
            _ => None,
        }
    }

    /// Whether it does the same as the mouse.
    pub fn is_click(&self) -> bool {
        matches!(self.name.as_str(), "Enter" | " ")
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Modifiers;

    use super::*;

    fn read(key: &str, typed: Option<&str>, modifiers: Modifiers) -> Option<(String, String)> {
        let key = Keystroke {
            modifiers,
            key: key.into(),
            key_char: typed.map(Into::into),
        };
        let pressed = Pressed::read(&key)?;
        let typed = pressed.typed.clone().unwrap_or(pressed.name.clone());
        Some((pressed.name, typed))
    }

    #[test]
    fn keys_have_the_names_that_they_have_in_a_browser() {
        let none = Modifiers::none();
        let shift = Modifiers::shift();
        for (key, typed, modifiers, name, writes) in [
            ("5", Some("5"), none, "5", "5"),
            ("a", Some("a"), none, "a", "a"),
            ("a", Some("A"), shift, "A", "A"),
            ("/", Some("?"), shift, "?", "?"),
            ("n", Some("т"), none, "n", "т"),
            ("n", Some("Т"), shift, "N", "Т"),
            ("ö", Some("ö"), none, "ö", "ö"),
            ("space", Some(" "), none, " ", " "),
            ("left", None, none, "ArrowLeft", "ArrowLeft"),
            ("backspace", None, none, "Backspace", "Backspace"),
            // Tests and some systems don't say what it writes.
            ("7", None, none, "7", "7"),
        ] {
            let expected = Some((name.to_owned(), writes.to_owned()));
            assert_eq!(read(key, typed, modifiers), expected, "{key}");
        }
    }

    #[test]
    fn sepulkit_keeps_its_own_keys() {
        for key in ["escape", "tab", "f5", "pagedown", "home"] {
            assert_eq!(read(key, None, Modifiers::none()), None, "{key}");
        }
        assert_eq!(read("c", None, Modifiers::control()), None);
        assert_eq!(read("1", None, Modifiers::alt()), None);
    }
}
