//! Files that were changed. Each of them has a line of its own, and what's different comes below that.

use sepulkit_highlight::Language;
use serde_json::Value;

use super::{Status, Tool};
use crate::{
    diff::{self, Maker},
    document::{Line, What},
    rich::Rich,
    safe, words,
};

/// What a tool says about one of the files that it has changed.
pub struct File<'a> {
    name: &'a str,
    /// Missing if there's nothing to compare, for example because it isn't text.
    diff: Option<&'a str>,
    note: String,
}

impl<'a> File<'a> {
    pub fn read(about: &'a Value) -> Option<Self> {
        let text = |name: &str| about.get(name).and_then(Value::as_str);
        let count = |name: &str| usize::try_from(about.get(name)?.as_u64()?).ok();
        let is_new = about.get("is_new") == Some(&Value::Bool(true));
        Some(Self {
            name: text("name").or_else(|| text("path"))?,
            diff: text("diff"),
            note: match is_new {
                true => note(count("added"), None, "new"),
                false => note(count("added"), count("removed"), ""),
            },
        })
    }

    pub fn line(&self, is_open: bool) -> Line {
        line(self.name, self.note.clone(), self.diff.map(|_| is_open))
    }

    pub fn difference(&self) -> Vec<diff::Piece> {
        difference(self.name, self.diff.unwrap_or_default())
    }
}

/// How much of a file is different, as far as that's known, and what else there's to say about it.
pub fn note(added: Option<usize>, removed: Option<usize>, more: &str) -> String {
    let count = match (added, removed) {
        (Some(added), Some(removed)) => words::changed(added, removed),
        (Some(added), None) => format!("+{}", words::grouped(added)),
        (None, Some(removed)) => format!("−{}", words::grouped(removed)),
        (None, None) => String::new(),
    };
    match (count.is_empty(), more.is_empty()) {
        (false, false) => format!("{count}, {more}"),
        _ => count + more,
    }
}

pub fn line(name: &str, note: String, is_open: Option<bool>) -> Line {
    Line {
        what: What::Call(Status::Done),
        tool: Tool::Edit,
        title: Rich::title(&safe::code_line(name)),
        code: Some(0),
        keeps_end: true,
        note,
        keeps_words: false,
        time: None,
        is_open,
    }
}

pub fn difference(name: &str, diff: &str) -> Vec<diff::Piece> {
    diff::read(diff, Maker::Unknown, Language::of_file(name))
}

/// The same for a single change, see [`diff::read_change`].
pub fn change(name: &str, diff: &str) -> (bool, Vec<diff::Piece>) {
    diff::read_change(diff, Language::of_file(name))
}
