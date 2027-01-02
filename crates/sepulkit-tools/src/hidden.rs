//! Takes out of a text what nobody should see by accident, such as a key of the user.
//!
//! A command can print a key although nobody wanted that: with the whole environment, with a file of a project, or in
//! an error. Programs also cut long values, or go on with them in the next line, and output arrives in pieces. So this
//! doesn't look for the whole key, but for everything that has [`ENOUGH`] characters in a row from it.
//!
//! It doesn't help against somebody who wants the key. Whoever encodes it gets it past this.

use std::{
    borrow::Cow,
    fmt,
    ops::Range,
    sync::{Arc, PoisonError, RwLock},
};

use memchr::memmem::Finder;
use sepulkit_core::{message::Part, tool::ToolOutcome};
use serde_json::Value;

/// What's there instead. An agent has to understand that this isn't in the file that it reads.
pub const INSTEAD: &str = "<key hidden by Sepulkit>";

/// With fewer characters in a row, it's only the beginning that all keys of a company have, or nobody can do anything
/// with it.
const ENOUGH: usize = 16;

/// If a piece of output ends with so many of them, the rest of the key may be in the next piece.
const MAYBE: usize = 4;

/// Wherever a part of a secret begins, if it's [long enough](ENOUGH), one of the blocks with this size is in there. So
/// it's enough to look for those.
const BLOCK: usize = ENOUGH / 2;

/// What should be hidden at the moment. All copies of this are about the same.
#[derive(Clone, Default)]
pub struct Hidden(Arc<RwLock<Arc<[Secret]>>>);

struct Secret {
    text: Box<[u8]>,
    /// Each of them with its place in the text.
    blocks: Vec<(usize, Finder<'static>)>,
}

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(INSTEAD)
    }
}

impl Hidden {
    /// From now on, nobody sees this one. Something short could be an ordinary word, so that isn't hidden.
    pub fn add(&self, secret: &str) {
        let text = secret.as_bytes();
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if text.len() < ENOUGH || all.iter().any(|it| *it.text == *text) {
            return;
        }
        let blocks = text.as_chunks::<BLOCK>().0.iter().enumerate();
        let blocks =
            blocks.map(|(number, block)| (number * BLOCK, Finder::new(block).into_owned()));
        let new = Secret {
            text: text.into(),
            blocks: blocks.collect(),
        };
        let known = all.iter().map(|it| Secret {
            text: it.text.clone(),
            blocks: it.blocks.clone(),
        });
        *all = known.chain([new]).collect();
    }

    pub fn is_empty(&self) -> bool {
        self.all().is_empty()
    }

    fn all(&self) -> Arc<[Secret]> {
        let all = self.0.read().unwrap_or_else(PoisonError::into_inner);
        all.clone()
    }

    pub fn hide<'a>(&self, text: &'a str) -> Cow<'a, str> {
        match hide(&self.all(), text.as_bytes()) {
            Cow::Borrowed(_) => Cow::Borrowed(text),
            // All of it is ASCII that was replaced, and so is what's there now.
            Cow::Owned(bytes) => Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()),
        }
    }

    /// The same for all texts in there.
    pub fn hide_in(&self, value: &mut Value) {
        match value {
            Value::String(text) => {
                if let Cow::Owned(hidden) = self.hide(text) {
                    *text = hidden;
                }
            }
            Value::Array(values) => values.iter_mut().for_each(|it| self.hide_in(it)),
            Value::Object(values) => values.values_mut().for_each(|it| self.hide_in(it)),
            _ => {}
        }
    }

    pub fn hide_in_parts(&self, parts: &mut [Part]) {
        for part in parts {
            if let Part::Text(text) = part
                && let Cow::Owned(hidden) = self.hide(text)
            {
                *text = hidden;
            }
        }
    }

    /// The same for all that a tool returns.
    pub fn hide_in_outcome(&self, outcome: &mut ToolOutcome) {
        self.hide_in_parts(&mut outcome.parts);
        self.hide_in(&mut outcome.details);
        outcome.state.iter_mut().for_each(|it| self.hide_in(it));
    }

    pub fn is_in(&self, text: impl AsRef<[u8]>) -> bool {
        !find(&self.all(), text.as_ref()).is_empty()
    }
}

fn hide<'a>(secrets: &[Secret], text: &'a [u8]) -> Cow<'a, [u8]> {
    match find(secrets, text) {
        found if found.is_empty() => Cow::Borrowed(text),
        found => Cow::Owned(without(text, &found, 0..text.len())),
    }
}

/// Where parts of secrets are, in order.
fn find(secrets: &[Secret], text: &[u8]) -> Vec<Range<usize>> {
    let found = secrets.iter().flat_map(|secret| secret.find(text));
    let mut found: Vec<_> = found.collect();
    found.sort_unstable_by_key(|range| range.start);
    found
}

/// This part of the text, without what was found.
fn without(text: &[u8], found: &[Range<usize>], part: Range<usize>) -> Vec<u8> {
    // One of them may have begun before it, and still go on behind it.
    if part.is_empty() {
        return Vec::new();
    }
    let (mut shown, mut end) = (Vec::with_capacity(part.len()), part.start);
    for range in found {
        if range.end <= end || range.start >= part.end {
            continue;
        }
        if range.start >= end || end == part.start {
            shown.extend_from_slice(&text[end..range.start.max(end)]);
            shown.extend_from_slice(INSTEAD.as_bytes());
        }
        end = range.end;
    }
    shown.extend_from_slice(&text[end.min(part.end)..part.end]);
    shown
}

impl Secret {
    /// Where parts of it are that are long enough.
    fn find(&self, text: &[u8]) -> Vec<Range<usize>> {
        let mut found: Vec<Range<usize>> = Vec::new();
        for (place, block) in &self.blocks {
            for at in block.find_iter(text) {
                if found.iter().any(|known| known.contains(&at)) {
                    continue;
                }
                let before = common_end(&text[..at], &self.text[..*place]);
                let after = common_start(&text[at..], &self.text[*place..]);
                if before + after >= ENOUGH {
                    found.push(at - before..at + after);
                }
            }
        }
        found
    }

    /// How long the end of this text is that's also in the secret. 0 if that isn't worth waiting for more.
    fn open_end(&self, text: &[u8]) -> usize {
        let Some(last) = text.len().checked_sub(MAYBE).map(|start| &text[start..]) else {
            return 0;
        };
        let places = self.text.windows(MAYBE).enumerate();
        let places = places.filter(|(_, window)| *window == last);
        let long = places.map(|(place, _)| common_end(text, &self.text[..place + MAYBE]));
        long.max().unwrap_or_default()
    }
}

fn common_start(one: &[u8], other: &[u8]) -> usize {
    one.iter()
        .zip(other)
        .take_while(|(one, other)| one == other)
        .count()
}

fn common_end(one: &[u8], other: &[u8]) -> usize {
    let (one, other) = (one.iter().rev(), other.iter().rev());
    one.zip(other)
        .take_while(|(one, other)| one == other)
        .count()
}

/// The same for something that arrives in pieces.
#[derive(Default)]
pub struct HiddenStream {
    hidden: Hidden,
    /// The last few bytes that everybody has seen, and then those that nobody has seen yet, because they may be the
    /// beginning of a secret.
    last: Vec<u8>,
    /// So many of them were seen.
    seen: usize,
}

impl HiddenStream {
    pub fn new(hidden: Hidden) -> Self {
        Self {
            hidden,
            ..Self::default()
        }
    }

    /// Returns what everybody may see by now.
    pub fn push<'a>(&mut self, bytes: &'a [u8]) -> Cow<'a, [u8]> {
        let secrets = self.hidden.all();
        if secrets.is_empty() && self.last.is_empty() {
            return Cow::Borrowed(bytes);
        }
        self.last.extend_from_slice(bytes);
        let open = secrets.iter().map(|secret| secret.open_end(&self.last));
        let open = open.max().unwrap_or_default();
        Cow::Owned(self.show(&secrets, self.last.len() - open))
    }

    pub fn hides(&self, text: &str) -> bool {
        self.hidden.is_in(text)
    }

    /// Nothing more comes. Returns the rest.
    pub fn end(&mut self) -> Vec<u8> {
        self.show(&self.hidden.all(), self.last.len())
    }

    fn show(&mut self, secrets: &[Secret], until: usize) -> Vec<u8> {
        let until = until.max(self.seen);
        let shown = without(&self.last, &find(secrets, &self.last), self.seen..until);
        // With fewer than that, nobody has waited for more.
        let old = until.saturating_sub(MAYBE - 1);
        self.last.drain(..old);
        self.seen = until - old;
        shown
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const KEY: &str = "sk-ant-api03-q7Zr_0mXw4TbN9cLhV2sYdKe8uJfGa1PoRi5-EnBtQxWzCk3MvHy6DlUgIjSAA";

    fn hidden() -> Hidden {
        let hidden = Hidden::default();
        hidden.add("sk-or-v1-0123456789abcdef0123456789abcdef");
        hidden.add(KEY);
        hidden
    }

    #[test]
    fn a_key_is_gone_wherever_it_is() {
        let hidden = hidden();
        for (text, expected) in [
            (KEY.to_owned(), "*"),
            (format!("KEY={KEY}\nPATH=/bin"), "KEY=*\nPATH=/bin"),
            (format!("{KEY}{KEY} ü {KEY}"), "** ü *"),
            // PowerShell cuts it or goes on in the next line.
            (format!("KEY  {}…", &KEY[..40]), "KEY  *…"),
            (
                format!("{}\n      {}", &KEY[..30], &KEY[30..]),
                "*\n      *",
            ),
            (format!("…{}", &KEY[KEY.len() - 16..]), "…*"),
            ("sk-or-v1-0123456789abcdef".into(), "*"),
        ] {
            assert_eq!(hidden.hide(&text), expected.replace('*', INSTEAD));
            assert!(hidden.is_in(&text));
        }
        for text in [
            "",
            "Keys start with sk-ant-api03- or with sk-or-v1-, and then there's more.",
            // Too little to be worth anything.
            &KEY[20..35],
            "nothing",
        ] {
            assert!(matches!(hidden.hide(text), Cow::Borrowed(_)), "{text}");
        }
        let mut value = json!({ "a": [KEY, 1, null], "b": { "c": format!("x{KEY}") }, "d": "e" });
        hidden.hide_in(&mut value);
        assert_eq!(
            value,
            json!({ "a": [INSTEAD, 1, null], "b": { "c": format!("x{INSTEAD}") }, "d": "e" })
        );
        assert_eq!(format!("{hidden:?}"), INSTEAD);

        let none = Hidden::default();
        none.add("password");
        assert!(!none.is_in("The password is password."));
    }

    #[test]
    fn pieces_hide_as_much_as_the_whole() {
        let hidden = hidden();
        let text = format!(
            "sk-ant is no key.\r\nKEY={KEY}\nü{}\n{KEY}{KEY}!sk-ant-api03-\nthe end sk-a",
            &KEY[5..50]
        );
        let expected = hidden.hide(&text).into_owned();
        assert!(!expected.contains("q7Zr"));
        for size in 1..=text.len() {
            let mut stream = HiddenStream::new(hidden.clone());
            let mut shown = Vec::new();
            for piece in text.as_bytes().chunks(size) {
                shown.extend_from_slice(&stream.push(piece));
                let so_far = String::from_utf8_lossy(&shown);
                assert!(!so_far.contains("q7Zr"), "pieces of {size}: {so_far}");
            }
            shown.extend(stream.end());
            let shown = String::from_utf8(shown).unwrap();
            // The first few characters may have been on their way before anybody could know what that is.
            let parts: Vec<_> = shown.split(INSTEAD).collect();
            let expected: Vec<_> = expected.split(INSTEAD).collect();
            assert_eq!(parts.len(), expected.len(), "pieces of {size}: {shown}");
            for (part, expected) in parts.into_iter().zip(expected) {
                let more = part.strip_prefix(expected);
                assert!(
                    more.is_some_and(|more| more.len() < MAYBE),
                    "pieces of {size}: {shown}"
                );
            }
        }
    }

    #[test]
    fn nothing_waits_without_a_reason() {
        let mut stream = HiddenStream::new(hidden());
        for prompt in ["Enter keys", "> ", "Password (sk): ", "100%"] {
            assert_eq!(*stream.push(prompt.as_bytes()), *prompt.as_bytes());
        }
        assert_eq!(*stream.push(b"sk-ant"), *b"");
        assert_eq!(*stream.push(b"hology"), *b"sk-anthology");
        // Somebody adds a key while a command runs.
        let hidden = Hidden::default();
        let mut stream = HiddenStream::new(hidden.clone());
        assert_eq!(*stream.push(b"one "), *b"one ");
        hidden.add(KEY);
        let two = format!("two {KEY}\n");
        assert_eq!(
            *stream.push(two.as_bytes()),
            *format!("two {INSTEAD}\n").as_bytes()
        );
    }
}
