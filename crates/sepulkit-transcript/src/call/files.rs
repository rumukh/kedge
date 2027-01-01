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
        let note = match (count("added"), count("removed")) {
            (Some(added), _) if is_new => format!("+{}, new", words::grouped(added)),
            (Some(added), Some(removed)) => words::changed(added, removed),
            _ if is_new => "new".to_owned(),
            _ => String::new(),
        };
        Some(Self {
            name: text("name").or_else(|| text("path"))?,
            diff: text("diff"),
            note,
        })
    }

    pub fn line(&self, is_open: bool) -> Line {
        Line {
            what: What::Call(Status::Done),
            tool: Tool::Edit,
            title: Rich::title(&safe::code_line(self.name)),
            code: Some(0),
            keeps_end: true,
            note: self.note.clone(),
            time: None,
            is_open: self.diff.map(|_| is_open),
        }
    }

    pub fn difference(&self) -> Vec<diff::Piece> {
        let diff = self.diff.unwrap_or_default();
        diff::read(diff, Maker::Unknown, Language::of_file(self.name))
    }
}
