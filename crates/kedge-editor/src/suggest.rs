//! The lists that open after `@` and `/`.
//!
//! The app gives the answers, and may take as long as it needs. Until then, the list shows what's
//! left of the last answer, and the user can go on typing.

use std::ops::Range;

use crate::{
    content::{File, Session},
    document::Document,
    fragment::{Chip, Fragment},
    markdown::Style,
    text::CHIP,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// `@`, for files and sessions.
    Mention,
    /// `/` at the start of the prompt, for commands.
    Command,
}

/// What the user is looking for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    /// The answer needs it.
    pub id: u64,
    pub trigger: Trigger,
    /// What was typed after the sign. Empty at first.
    pub text: String,
}

/// One entry of a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// Shown next to the label, but quieter. For example the folder of a file, or what a command
    /// does.
    pub detail: String,
    pub choice: Choice,
}

/// What replaces the sign and the text after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    File(File),
    Session(Session),
    /// For commands, with the `/`.
    Text(String),
}

impl Choice {
    fn into_fragment(self) -> Fragment {
        let mut fragment = match self {
            Self::File(file) => Fragment::from_chip(Chip::File(file.into())),
            Self::Session(session) => Fragment::from_chip(Chip::Session(session.into())),
            Self::Text(text) => Fragment::from_text(&text),
        };
        fragment.push(Fragment::from_text(" "));
        fragment
    }
}

#[derive(Debug, Default)]
pub struct Suggestions {
    open: Option<List>,
    /// The user has closed the list of the sign at this position.
    dismissed: Option<usize>,
    last_id: u64,
    commands: Vec<String>,
}

#[derive(Debug)]
pub struct List {
    query: Query,
    /// The sign and what follows it.
    range: Range<usize>,
    items: Vec<Suggestion>,
    selected: usize,
    /// Whether the app is still looking.
    is_waiting: bool,
}

impl List {
    pub fn trigger(&self) -> Trigger {
        self.query.trigger
    }

    pub fn items(&self) -> &[Suggestion] {
        &self.items
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn is_waiting(&self) -> bool {
        self.is_waiting
    }

    /// Where the sign is.
    pub fn start(&self) -> usize {
        self.range.start
    }
}

impl Suggestions {
    pub fn list(&self) -> Option<&List> {
        self.open.as_ref()
    }

    /// Call this after every change of the text or the cursor. `has_typed` tells whether the user
    /// has typed something. Returns what the app should look for now, if that's different.
    pub fn update(&mut self, document: &Document, has_typed: bool) -> Option<Query> {
        let Some((trigger, range)) = find_trigger(document) else {
            self.open = None;
            self.dismissed = None;
            return None;
        };
        if self.dismissed == Some(range.start) {
            return None;
        }
        self.dismissed = None;
        let text = &document.text().as_str()[range.start + 1..range.end];
        let is_same_list = self
            .open
            .as_ref()
            .is_some_and(|open| open.query.trigger == trigger && open.range.start == range.start);
        if !is_same_list && !has_typed {
            // The cursor only came along here.
            self.open = None;
            return None;
        }
        if let Some(open) = &mut self.open
            && is_same_list
            && open.query.text == text
        {
            open.range = range;
            return None;
        }

        self.last_id += 1;
        let query = Query {
            id: self.last_id,
            trigger,
            text: text.into(),
        };
        let last = self.open.take().filter(|_| is_same_list);
        let mut items = last.map_or_else(Vec::new, |open| open.items);
        items.retain(|item| matches(&item.label, text) || matches(&item.detail, text));
        self.open = Some(List {
            query: query.clone(),
            range,
            items,
            selected: 0,
            is_waiting: true,
        });
        Some(query)
    }

    /// Shows an answer. The app can give several for the same query, each with everything it has
    /// found so far. An answer that comes too late is ignored.
    pub fn answer(&mut self, id: u64, items: Vec<Suggestion>, is_last: bool) -> bool {
        let Some(open) = self.open.as_mut().filter(|open| open.query.id == id) else {
            return false;
        };
        if open.query.trigger == Trigger::Command {
            for item in &items {
                if let Choice::Text(text) = &item.choice
                    && !self.commands.contains(text)
                {
                    self.commands.push(text.clone());
                }
            }
        }
        // What the user has already selected stays selected.
        let selected = open.items.get(open.selected).filter(|_| open.selected > 0);
        let selected = selected.and_then(|last| items.iter().position(|item| item == last));
        open.selected = selected.unwrap_or(0);
        open.items = items;
        open.is_waiting = !is_last;
        true
    }

    /// Selects the entry some places further down, or up if that's negative. After the last one
    /// comes the first.
    pub fn select(&mut self, by: isize) -> bool {
        match &mut self.open {
            Some(open) if !open.items.is_empty() => {
                let count = open.items.len() as isize;
                open.selected = (open.selected as isize + by).rem_euclid(count) as usize;
                true
            }
            _ => false,
        }
    }

    /// Forgets the list, but not that the user has looked for something: [`Self::update`] can open
    /// another one for the same sign. Returns whether there was one.
    pub fn close(&mut self) -> bool {
        self.open.take().is_some()
    }

    pub fn dismiss(&mut self) -> bool {
        let Some(open) = self.open.take() else {
            return false;
        };
        self.dismissed = Some(open.range.start);
        true
    }

    /// The range to replace, and with what.
    pub fn choose(&mut self, index: Option<usize>) -> Option<(Range<usize>, Fragment)> {
        let open = self.open.as_ref()?;
        let item = open.items.get(index.unwrap_or(open.selected))?.clone();
        let range = open.range.clone();
        self.open = None;
        Some((range, item.choice.into_fragment()))
    }

    /// All commands, with the `/`, so that they can be recognised before the user has looked for
    /// any.
    pub fn set_commands(&mut self, commands: Vec<String>) {
        self.commands = commands;
    }

    /// Whether the text starts with a command that the app knows. Returns how long it is.
    pub fn command_len(&self, text: &str) -> Option<usize> {
        let word = text.split(char::is_whitespace).next()?;
        let is_known = self.commands.iter().any(|command| command == word);
        is_known.then_some(word.len())
    }
}

/// The sign that the cursor is behind, with everything up to the cursor.
fn find_trigger(document: &Document) -> Option<(Trigger, Range<usize>)> {
    if document.has_selection() || document.composing().is_some() {
        return None;
    }
    let text = document.text();
    let head = document.head();
    let index = text.line_at(head);
    let line = text.line_start(index);
    let style = document.style(index);
    let is_code = style.spans.iter().any(|span| {
        span.style.has(Style::CODE)
            && line + span.range.start < head
            && head < line + span.range.end
    });
    if style.kind.is_code() || is_code {
        return None;
    }

    let before = &text.as_str()[line..head];
    let word = before
        .rfind(|c: char| c.is_whitespace() || c == CHIP)
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(0, char::len_utf8)
        });
    let start = line + word;
    let word = &before[word..];
    if let Some(name) = word.strip_prefix('/') {
        // `/usr/bin` is a path.
        let is_first = text.as_str()[..start].trim().is_empty();
        return (is_first && !name.contains('/')).then_some((Trigger::Command, start..head));
    }
    let at = word.find('@')?;
    // `me@example.org` is an address.
    let is_start = !word[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
    is_start.then_some((Trigger::Mention, start + at..head))
}

/// Whether a text has all the letters in the same order.
fn matches(text: &str, letters: &str) -> bool {
    let mut text = text.chars().flat_map(char::to_lowercase);
    let mut letters = letters.chars().flat_map(char::to_lowercase);
    letters.all(|letter| text.any(|character| character == letter))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Selection;

    fn document(text: &str) -> Document {
        let end = Selection {
            anchor: text.len(),
            head: text.len(),
        };
        Document::new(&Fragment::from_text(text), end)
    }

    fn file(name: &str) -> Suggestion {
        Suggestion {
            label: name.into(),
            detail: "src".into(),
            choice: Choice::File(File {
                path: format!("src/{name}"),
                label: name.into(),
                is_here: false,
            }),
        }
    }

    fn command(name: &str) -> Suggestion {
        Suggestion {
            label: name.into(),
            detail: String::new(),
            choice: Choice::Text(format!("/{name}")),
        }
    }

    fn labels(suggestions: &Suggestions) -> Vec<&str> {
        let list = suggestions.list().expect("the list is open");
        list.items()
            .iter()
            .map(|item| item.label.as_str())
            .collect()
    }

    #[test]
    fn the_signs_only_count_where_they_mean_something() {
        for (text, expected) in [
            ("@", Some((Trigger::Mention, ""))),
            ("see @ma", Some((Trigger::Mention, "ma"))),
            ("(@ma", Some((Trigger::Mention, "ma"))),
            ("a\n@src/ma", Some((Trigger::Mention, "src/ma"))),
            ("me@example", None),
            ("@a b", None),
            ("`@a` @b", Some((Trigger::Mention, "b"))),
            ("```\n@a", None),
            ("/", Some((Trigger::Command, ""))),
            ("\n /rev", Some((Trigger::Command, "rev"))),
            ("/usr/bin", None),
            ("a /rev", None),
            ("and/or", None),
        ] {
            let document = document(text);
            let found = find_trigger(&document);
            let found = found.map(|(trigger, range)| {
                (
                    trigger,
                    &document.text().as_str()[range.start + 1..range.end],
                )
            });
            assert_eq!(found, expected, "{text:?}");
        }
    }

    #[test]
    fn typing_goes_on_while_the_app_is_looking() {
        let mut suggestions = Suggestions::default();
        let first = suggestions.update(&document("@"), true).unwrap();
        assert_eq!((first.trigger, first.text.as_str()), (Trigger::Mention, ""));
        assert!(suggestions.list().unwrap().is_waiting());
        assert!(suggestions.answer(first.id, vec![file("main.rs"), file("text.rs")], true));

        // The last answer still helps while the next one isn't there.
        let second = suggestions.update(&document("@m"), true).unwrap();
        assert_eq!(labels(&suggestions), ["main.rs"]);
        assert!(!suggestions.answer(first.id, vec![file("late.rs")], true));
        assert_eq!(labels(&suggestions), ["main.rs"]);
        assert!(suggestions.answer(second.id, vec![file("mod.rs")], false));
        assert!(suggestions.answer(second.id, vec![file("mod.rs"), file("main.rs")], true));
        assert_eq!(labels(&suggestions), ["mod.rs", "main.rs"]);
        assert!(!suggestions.list().unwrap().is_waiting());
        assert_eq!(suggestions.update(&document("@m"), false), None);

        suggestions.update(&document("@m "), true);
        assert!(suggestions.list().is_none());
    }

    #[test]
    fn a_choice_replaces_the_sign_and_what_follows() {
        let mut suggestions = Suggestions::default();
        let query = suggestions.update(&document("see @ma"), true).unwrap();
        suggestions.answer(
            query.id,
            vec![file("a.rs"), file("b.rs"), file("c.rs")],
            true,
        );
        assert!(suggestions.select(-1));
        assert!(suggestions.select(1));
        assert!(suggestions.select(1));
        // More results don't change what's selected.
        suggestions.answer(
            query.id,
            vec![file("0.rs"), file("a.rs"), file("b.rs")],
            true,
        );
        let (range, fragment) = suggestions.choose(None).unwrap();
        assert_eq!(
            (range, fragment.to_plain_text()),
            (4..7, "src/b.rs ".into())
        );
        assert!(suggestions.list().is_none());
    }

    #[test]
    fn a_dismissed_list_stays_closed_until_the_next_sign() {
        let mut suggestions = Suggestions::default();
        suggestions.update(&document("@"), true).unwrap();
        assert!(suggestions.dismiss());
        assert!(!suggestions.dismiss());
        assert_eq!(suggestions.update(&document("@a"), true), None);
        assert!(suggestions.update(&document("@a @"), true).is_some());
    }

    #[test]
    fn a_list_only_opens_while_typing() {
        let mut suggestions = Suggestions::default();
        assert_eq!(suggestions.update(&document("@a"), false), None);
        assert!(suggestions.update(&document("@a"), true).is_some());
    }

    #[test]
    fn known_commands_can_be_recognised() {
        let mut suggestions = Suggestions::default();
        assert_eq!(suggestions.command_len("/review it"), None);
        let query = suggestions.update(&document("/"), true).unwrap();
        suggestions.answer(query.id, vec![command("review")], true);
        assert_eq!(suggestions.command_len("/review it"), Some(7));
        assert_eq!(suggestions.command_len("/reviews"), None);
        assert_eq!(suggestions.command_len("review"), None);
    }
}
