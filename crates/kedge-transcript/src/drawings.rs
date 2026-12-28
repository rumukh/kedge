//! What extensions draw in a chat: the results of their tools, and blocks of code in replies.
//!
//! A [`Subject`] says what there is to draw. Nobody asks for it before somebody sees its row, see
//! [`Document::see`](crate::document::Document::see). [`make`] takes a while, so that's something
//! for another thread. Until then, code is shown as code.

use std::{collections::HashMap, sync::Arc};

use kedge_link::extensions::parts::Part;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::{contents::Read, parts::Sheet};

/// About how much memory all drawings of a chat may need together. If it's more, those that were
/// made first go, unless somebody sees them. They're made again if somebody goes back to them.
const MOST_MEMORY: usize = 32 << 20;

/// A block of code in a language that an extension can draw.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Draw {
    /// In lower case.
    pub language: String,
    /// As the model has written it.
    pub code: String,
}

/// Something to draw. Two that are the same look the same.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Subject {
    /// Its extension has to be asked for the tree of parts.
    Code(Draw),
    /// What Kedge knows about a call, as JSON. The tree is in there.
    Details(String),
    /// The same, but it has to be loaded.
    Far(Read),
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
        Subject::Code(_) => Some(json),
        Subject::Details(_) | Subject::Far(_) => {
            let details: Details = serde_json::from_str(json)
                .map_err(|_| "The host has sent something that Kedge can't read.")?;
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
    /// How many have arrived.
    count: usize,
    /// While this is set, what didn't work is wanted again.
    pub tries_again: bool,
}

#[derive(Debug, Default)]
struct Known {
    /// It stays until there's a newer one.
    shown: Shown,
    /// Who was asked last.
    painter: Option<Painter>,
    is_coming: bool,
    /// The number of its arrival.
    number: usize,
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
        let is_old = known.painter.as_ref() != painter;
        let is_wanted = !known.is_coming && (is_old || has_failed);
        (known.shown.clone(), is_wanted)
    }

    /// Notes that somebody asks for it now. Returns whether nobody has done that before.
    pub fn ask(&mut self, subject: &Arc<Subject>) -> bool {
        let painter = match &**subject {
            Subject::Code(draw) => self.painters.get(&draw.language).cloned(),
            Subject::Details(_) | Subject::Far(_) => None,
        };
        let known = self.known.entry(subject.clone()).or_default();
        if known.is_coming {
            return false;
        }
        (known.painter, known.is_coming) = (painter, true);
        true
    }

    /// Whether somebody waits for it.
    pub fn is_coming(&self, subject: &Subject) -> bool {
        self.known.get(subject).is_some_and(|it| it.is_coming)
    }

    pub fn arrived(&mut self, subject: &Subject, shown: Shown) {
        self.count += 1;
        // Nobody has asked for it if the user has just switched that off.
        if let Some(known) = self.known.get_mut(subject) {
            (known.shown, known.is_coming, known.number) = (shown, false, self.count);
        }
    }

    /// Forgets the oldest ones if they need too much memory. `is_seen` says which of them have to
    /// stay. Returns those that are gone.
    pub fn make_room(&mut self, is_seen: impl Fn(&Subject) -> bool) -> Vec<Arc<Subject>> {
        let mut all: Vec<(usize, usize, Arc<Subject>)> = Vec::new();
        for (subject, known) in &self.known {
            if let Shown::Sheet(sheet) = &known.shown {
                all.push((known.number, sheet.memory(), subject.clone()));
            }
        }
        let mut used: usize = all.iter().map(|(_, memory, _)| memory).sum();
        all.sort_by_key(|(number, ..)| *number);
        let mut gone = Vec::new();
        for (_, memory, subject) in all {
            if used <= MOST_MEMORY {
                break;
            }
            if !is_seen(&subject) {
                self.known.remove(&subject);
                used -= memory;
                gone.push(subject);
            }
        }
        gone
    }

    /// Nothing of extensions is shown any more, so nobody needs it.
    pub fn clear(&mut self) {
        self.known.clear();
    }
}
