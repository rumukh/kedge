//! The user's own variables, where commands are locked in.
//!
//! Windows keeps them in the registry, and programs in a lock can read them there, because .NET and others don't work
//! without a look into it. Many people have keys among them. So the user hears which ones that could be before a command
//! may use the internet. And what a command prints has something else in their place, so that no list of all variables
//! brings them into the conversation. That's for mistakes: a program can still write a value in another form.

use std::{borrow::Cow, mem, path::Path};

use super::in_one_line;
use crate::trust::quote;

/// What's there instead of a value.
const HIDDEN: &str = "[hidden by Sepulkit]";

/// The variables that could have a key in them, and that commands in a lock don't get.
pub fn private() -> Vec<(String, String)> {
    let mut all = everything();
    all.retain(|(name, value)| could_be_key(name, value));
    all
}

/// Those of the user, and those for everybody on this computer.
#[cfg(all(windows, not(test)))]
fn everything() -> Vec<(String, String)> {
    use windows_registry::{CURRENT_USER, LOCAL_MACHINE};

    const SYSTEM: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
    let places = [CURRENT_USER.open("Environment"), LOCAL_MACHINE.open(SYSTEM)];
    let values = places.iter().flatten().filter_map(|key| key.values().ok());
    let texts = values
        .flatten()
        .filter_map(|(name, value)| Some((name, String::try_from(value).ok()?)));
    texts
        .filter(|(name, _)| !crate::stranger::is_plain(name))
        .collect()
}

/// Nothing is locked in there.
#[cfg(all(not(windows), not(test)))]
fn everything() -> Vec<(String, String)> {
    Vec::new()
}

/// Tests never look at the real ones.
#[cfg(test)]
fn everything() -> Vec<(String, String)> {
    let path = match cfg!(windows) {
        true => r"C:\made up\bin;%USERPROFILE%\bin",
        false => "/made up/bin;%HOME%/bin",
    };
    let all = [
        ("MADE_UP_KEY", "made-up-0123456789"),
        ("Path", path),
        ("MODE", "development"),
    ];
    all.map(|(name, value)| (name.into(), value.into())).into()
}

/// Most of them only have a path or a word in them. If somebody replaced "development" everywhere, nobody would understand
/// what a build prints.
fn could_be_key(name: &str, value: &str) -> bool {
    const SIGNS: [&str; 6] = ["key", "token", "secret", "pass", "pwd", "credential"];
    let is_path = |part: &str| {
        let part = part.trim().trim_matches('"');
        let starts_with_variable = || part.strip_prefix('%').is_some_and(|it| it.contains('%'));
        part.is_empty() || Path::new(part).is_absolute() || starts_with_variable()
    };
    if value.split(';').all(is_path) {
        return false;
    }
    let name = name.to_lowercase();
    match SIGNS.iter().any(|sign| name.contains(sign)) {
        true => value.len() >= 6,
        false => value.len() >= 8 && !value.bytes().all(|it| it.is_ascii_alphabetic()),
    }
}

/// For the question about the internet. `None` if there's nothing to say.
pub fn warning() -> Option<String> {
    const MOST: usize = 8;
    let private = private();
    let mut names: Vec<_> = private
        .iter()
        .map(|(name, _)| quote(&in_one_line(name)))
        .collect();
    if names.len() > MOST {
        let more = names.split_off(MOST).len();
        names.push(format!("{more} more"));
    }
    let last = names.pop()?;
    let (them, all) = match names.len() {
        0 => ("variable", last),
        _ => ("variables", format!("{} and {last}", names.join(", "))),
    };
    Some(format!(
        "Programs in there can also read your Windows {them} {all}."
    ))
}

/// Puts [`HIDDEN`] in the place of each value.
#[derive(Default)]
pub struct Mask {
    values: Vec<Vec<u8>>,
    /// The end of what has come, as long as it could be the beginning of one of them.
    held: Vec<u8>,
}

enum Found {
    Nothing,
    /// The text ends before the value does.
    Start,
    /// With so many bytes.
    All(usize),
}

impl Mask {
    pub fn new(values: impl IntoIterator<Item = String>) -> Self {
        let values = values.into_iter().map(String::into_bytes);
        Self {
            values: values.filter(|it| !it.is_empty()).collect(),
            held: Vec::new(),
        }
    }

    /// For what another host has begun to hide. It only says what it has [held](Self::held).
    pub fn going_on(held: Vec<u8>) -> Self {
        Self {
            held,
            ..Self::of_user()
        }
    }

    pub fn of_user() -> Self {
        Self::new(private().into_iter().map(|(_, value)| value))
    }

    /// `None` if it doesn't hide anything.
    pub fn held(&self) -> Option<Vec<u8>> {
        (!self.values.is_empty()).then(|| self.held.clone())
    }

    /// `is_end` says whether nothing comes after this.
    pub fn hide<'a>(&mut self, bytes: &'a [u8], is_end: bool) -> Cow<'a, [u8]> {
        if self.values.is_empty() && self.held.is_empty() {
            return Cow::Borrowed(bytes);
        }
        let mut text = mem::take(&mut self.held);
        text.extend_from_slice(bytes);
        let mut shown = Vec::with_capacity(text.len());
        let mut rest = &*text;
        while !rest.is_empty() {
            let may_start = |byte: &u8| self.values.iter().any(|value| value[0] == *byte);
            let start = rest.iter().position(may_start).unwrap_or(rest.len());
            shown.extend_from_slice(&rest[..start]);
            rest = &rest[start..];
            let (mut longest, mut is_open) = (None, false);
            for value in &self.values {
                match find(value, rest) {
                    Found::Nothing => {}
                    Found::Start => is_open = true,
                    Found::All(length) => longest = longest.max(Some(length)),
                }
            }
            if is_open && !is_end && !rest.is_empty() {
                self.held = rest.to_vec();
                break;
            }
            if let Some(length) = longest {
                shown.extend_from_slice(HIDDEN.as_bytes());
                rest = &rest[length..];
            } else if let Some((first, others)) = rest.split_first() {
                shown.push(*first);
                rest = others;
            }
        }
        Cow::Owned(shown)
    }
}

/// Whether a text starts with a value. PowerShell breaks long lines and starts the next one with spaces, so that doesn't
/// count.
fn find(value: &[u8], text: &[u8]) -> Found {
    let (mut at, mut known) = (0, 0);
    while known < value.len() {
        match text.get(at) {
            None => return Found::Start,
            Some(byte) if *byte == value[known] => {
                at += 1;
                known += 1;
            }
            Some(b'\r' | b'\n') if known > 0 => {
                let next = text[at..].iter().position(|it| !b"\r\n ".contains(it));
                at = next.map_or(text.len(), |next| at + next);
            }
            Some(_) => return Found::Nothing,
        }
    }
    Found::All(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(mask: &mut Mask, pieces: &[&[u8]]) -> String {
        let mut shown = Vec::new();
        for piece in pieces {
            shown.extend_from_slice(&mask.hide(piece, false));
        }
        shown.extend_from_slice(&mask.hide(b"", true));
        String::from_utf8(shown).unwrap()
    }

    fn mask() -> Mask {
        Mask::new(["abc-123-abd", "abc-123", "xyz-äöü"].map(String::from))
    }

    #[test]
    fn a_value_is_hidden_however_it_arrives() {
        let text = "a abc-12 abc-123! KEY=abc-123-abd\r\nabc-123-ab xyz-äöü\nab";
        let expected = "a abc-12 [hidden by Sepulkit]! KEY=[hidden by Sepulkit]\r\n\
                        [hidden by Sepulkit]-ab [hidden by Sepulkit]\nab";
        let bytes = text.as_bytes();
        for first in 0..=bytes.len() {
            for second in first..=bytes.len() {
                let pieces = [&bytes[..first], &bytes[first..second], &bytes[second..]];
                let said = hidden(&mut mask(), &pieces);
                assert_eq!(said, expected, "{first} {second}");
            }
        }
        // Somebody who waits sees everything that can't be a part of one.
        let mut mask = mask();
        assert_eq!(&*mask.hide(b"Password: ", false), b"Password: ");
        assert_eq!(&*mask.hide(b"b, a", false), b"b, ");
        assert_eq!(&*mask.hide(b"nd", false), b"and");
        assert_eq!(hidden(&mut Mask::default(), &[bytes]), text);
    }

    /// That's how PowerShell shows a long one in a list.
    #[test]
    fn a_value_is_hidden_over_several_lines() {
        let text = "KEY  : abc-1\r\n       23-ab\n       d\nPATH : a\n       b\n";
        let expected = "KEY  : [hidden by Sepulkit]\nPATH : a\n       b\n";
        assert_eq!(hidden(&mut mask(), &[text.as_bytes()]), expected);
    }

    #[test]
    fn another_host_goes_on_with_it() {
        let mut first = Mask::of_user();
        assert_eq!(&*first.hide(b"KEY=made-up-01", false), b"KEY=");
        let mut next = Mask::going_on(first.held().unwrap());
        assert_eq!(hidden(&mut next, &[b"23456789."]), "[hidden by Sepulkit].");
        assert_eq!(Mask::default().held(), None);
    }

    #[test]
    fn only_what_could_be_a_key_counts() {
        let absolute = if cfg!(windows) {
            r"C:\made up"
        } else {
            "/made up"
        };
        for (name, value, expected) in [
            ("OPENAI", "sk-proj-0123456789", true),
            ("DATABASE", "postgres://ada:secret@localhost/shop", true),
            ("DB_PASSWORD", "horses", true),
            ("DB_PASSWORD", "horse", false),
            ("NODE_ENV", "development", false),
            ("KEYBOARD", "us", false),
            ("CI", "1", false),
            ("API_KEY_FILE", absolute, false),
            (
                "TOOLS",
                &format!("{absolute};\"{absolute}\";%HOME%/bin;"),
                false,
            ),
            ("EMPTY_KEY", "", false),
        ] {
            assert_eq!(could_be_key(name, value), expected, "{name}={value}");
        }
    }

    #[test]
    fn the_user_hears_names_and_no_values() {
        let warning = warning().unwrap();
        let expected = "Programs in there can also read your Windows variable `MADE_UP_KEY`.";
        assert_eq!(warning, expected);
    }
}
