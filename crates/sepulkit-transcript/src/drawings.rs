//! What extensions draw in a chat: the results of their tools, and blocks of code in replies.
//!
//! A [`Subject`] says what there is to draw. Nobody asks for it before somebody sees its row, see
//! [`Document::see`](crate::document::Document::see). [`make`] takes a while, so that's something
//! for another thread. Until then, code is shown as code.

use std::{collections::HashMap, sync::Arc};

use sepulkit_link::extensions::parts::Part;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::{contents::Read, parts::Sheet};

/// About how much memory all drawings of a chat may need together. If it's more, those that were
/// made first go, unless somebody sees them. They're made again if somebody goes back to them.
const MOST_MEMORY: usize = 32 << 20;

/// Something to draw. Two that are the same look the same.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// A block of code. Its extension has to be asked for the tree of parts.
    Code {
        /// In lower case.
        language: String,
        /// As the model has written it.
        code: String,
    },
    /// What Sepulkit knows about a call, as JSON. The tree is in there.
    Details(String),
    /// The same, but it has to be loaded.
    Far(Read),
}

/// The wish to have something drawn. If somebody else has to draw it later on, there's another one,
/// and an answer to this one doesn't count any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    pub subject: Arc<Subject>,
    number: u64,
}

impl Order {
    /// Its language and the code, if that's what it's about.
    pub fn code(&self) -> Option<(&str, &str)> {
        match &*self.subject {
            Subject::Code { language, code } => Some((language, code)),
            Subject::Details(_) | Subject::Far(_) => None,
        }
    }
}

/// The extension that draws a language. Another version of it can do that in another way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Painter {
    pub extension: String,
    pub version: u32,
}

/// By the names of the languages, in lower case.
pub type Painters = HashMap<String, Painter>;

/// Makes something to show from what has arrived for a subject, which is a tree of parts or the
/// details of a call. It's empty if there's nothing in there.
pub fn make(subject: &Subject, json: &str) -> Result<Sheet, String> {
    #[derive(Deserialize)]
    struct Details<'a> {
        #[serde(borrow, default)]
        view: Option<&'a RawValue>,
    }
    let tree = match subject {
        Subject::Code { .. } => Some(json),
        Subject::Details(_) | Subject::Far(_) => {
            let details: Details = serde_json::from_str(json)
                .map_err(|_| "The host has sent something that Sepulkit can't read.")?;
            details.view.map(RawValue::get)
        }
    };
    Ok(match tree {
        Some(tree) => Sheet::still(Part::read(tree)?),
        None => Sheet::default(),
    })
}

/// What's known about all subjects of a chat.
#[derive(Debug, Default)]
pub struct Drawings {
    painters: Painters,
    /// Extensions may not draw anything here.
    pub is_off: bool,
    known: HashMap<Arc<Subject>, Known>,
    /// How many orders there were, and how many answers.
    orders: u64,
    answers: u64,
    /// While this is set, what didn't work is wanted again.
    pub tries_again: bool,
}

#[derive(Debug, Default)]
struct Known {
    /// It stays until there's a newer one.
    shown: Shown,
    /// Who has made that. Nobody has to, if it's what a tool has for the user.
    painter: Option<Painter>,
    /// Somebody is at it: the number of the order, and who got it.
    order: Option<(u64, Option<Painter>)>,
    /// The number of its answer.
    age: u64,
}

#[derive(Clone, Debug, Default)]
pub enum Shown {
    #[default]
    Unknown,
    Sheet(Arc<Sheet>),
    /// There's nothing to see, or the extension doesn't want to draw this.
    Nothing,
    Failed(String),
}

impl Drawings {
    pub fn off() -> Self {
        Self {
            is_off: true,
            ..Self::default()
        }
    }

    pub fn painter(&self, language: &str) -> Option<&Painter> {
        self.painters.get(language).filter(|_| !self.is_off)
    }

    /// All languages that extensions draw.
    pub fn languages(&self) -> Vec<String> {
        self.painters.keys().cloned().collect()
    }

    /// The languages that somebody else draws from now on, or another version. `None` if nothing is
    /// different.
    pub fn set_painters(&mut self, painters: Painters) -> Option<Vec<String>> {
        let is_other = |(language, painter): &(&String, &Painter), all: &Painters| {
            all.get(*language) != Some(*painter)
        };
        let new = painters.iter().filter(|it| is_other(it, &self.painters));
        let old = self.painters.iter().filter(|it| is_other(it, &painters));
        let changed: Vec<String> = new.chain(old).map(|(name, _)| name.clone()).collect();
        self.painters = painters;
        (!changed.is_empty()).then_some(changed)
    }

    /// What's there, and whether somebody has to ask for it, or for a newer one.
    pub fn look(&self, subject: &Subject, painter: Option<&Painter>) -> (Shown, bool) {
        let Some(known) = self.known.get(subject) else {
            return (Shown::Unknown, true);
        };
        let has_failed = matches!(known.shown, Shown::Failed(_)) && self.tries_again;
        let is_wanted = match &known.order {
            Some((_, asked)) => asked.as_ref() != painter,
            None => known.painter.as_ref() != painter || has_failed,
        };
        // Nobody should take the drawing of one extension for one of another.
        let extension = |painter: Option<&Painter>| painter.map(|it| it.extension.clone());
        let shown = match extension(known.painter.as_ref()) == extension(painter) {
            true => known.shown.clone(),
            false => Shown::Unknown,
        };
        (shown, is_wanted)
    }

    /// Somebody wants to see it now. `None` if it's on its way already.
    pub fn ask(&mut self, subject: &Arc<Subject>) -> Option<Order> {
        let painter = match &**subject {
            Subject::Code { language, .. } => self.painters.get(language).cloned(),
            Subject::Details(_) | Subject::Far(_) => None,
        };
        let known = self.known.entry(subject.clone()).or_default();
        if matches!(&known.order, Some((_, asked)) if *asked == painter) {
            return None;
        }
        self.orders += 1;
        known.order = Some((self.orders, painter));
        Some(Order {
            subject: subject.clone(),
            number: self.orders,
        })
    }

    /// The order that somebody waits for.
    pub fn order(&self, subject: Subject) -> Option<Order> {
        let (number, _) = self.known.get(&subject)?.order.as_ref()?;
        Some(Order {
            subject: subject.into(),
            number: *number,
        })
    }

    /// Returns whether anybody still waits for this answer.
    pub fn answered(&mut self, order: &Order, shown: Shown) -> bool {
        let Some(known) = self.known.get_mut(&order.subject) else {
            return false;
        };
        let answered = known.order.take_if(|(number, _)| *number == order.number);
        let Some((_, painter)) = answered else {
            return false;
        };
        self.answers += 1;
        (known.shown, known.painter, known.age) = (shown, painter, self.answers);
        true
    }

    /// Forgets the oldest ones if all of them need too much memory. `is_seen` says which of them
    /// have to stay. Returns those that are gone.
    pub fn make_room(&mut self, is_seen: impl Fn(&Subject) -> bool) -> Vec<Arc<Subject>> {
        let all = self.known.iter();
        let mut used: usize = all.map(|(subject, known)| known.memory(subject)).sum();
        if used <= MOST_MEMORY {
            return Vec::new();
        }
        let done = self.known.iter().filter(|(_, known)| known.order.is_none());
        let done = done.map(|(subject, known)| (known.age, subject.clone()));
        let mut done: Vec<(u64, Arc<Subject>)> = done.collect();
        done.sort_by_key(|(age, _)| *age);
        let mut gone = Vec::new();
        for (_, subject) in done {
            if used <= MOST_MEMORY {
                break;
            }
            if !is_seen(&subject)
                && let Some(known) = self.known.remove(&subject)
            {
                used -= known.memory(&subject);
                gone.push(subject);
            }
        }
        gone
    }

    /// Nothing of extensions is shown any more, so nobody needs it. No answer counts from now on.
    pub fn clear(&mut self) {
        self.known.clear();
    }
}

impl Known {
    fn memory(&self, subject: &Subject) -> usize {
        let written = match subject {
            Subject::Code { code, .. } => code.len(),
            Subject::Details(json) => json.len(),
            Subject::Far(_) => 0,
        };
        let drawn = match &self.shown {
            Shown::Sheet(sheet) => sheet.memory(),
            Shown::Unknown | Shown::Nothing | Shown::Failed(_) => 0,
        };
        500 + written + drawn
    }
}
