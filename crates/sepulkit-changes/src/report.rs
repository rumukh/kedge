//! What came of a turn, as it's saved with the session.

use std::collections::BTreeMap;

use sepulkit_core::id::PromptId;
use sepulkit_tools::Hidden;
use serde::{Deserialize, Serialize};

use crate::{
    look::{Name, name_of, path_of},
    rules::{self, Evidence, Known},
    span::Span,
};

/// It's saved, so it may only grow.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    /// The top of the project, with `/`. Without Git, it's the folder of the session.
    pub top: String,
    /// The folder of the session from there on. Empty if it's the same.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(flatten)]
    pub evidence: Evidence,
}

impl Report {
    /// This takes some time if many files have changed.
    ///
    /// The lines around a change can have a key of the user, and all of this is saved and shown. So nobody sees what's
    /// `hidden`. Those who compare the files do, or they'd miss that a key has changed.
    pub fn of(span: &Span, hidden: &Hidden) -> Self {
        let (folder, top) = (&span.begun.folder, span.begun.base());
        let mut evidence = span.evidence();
        let between = evidence.between.iter_mut();
        let pieces = evidence.files.values_mut().flatten();
        let pieces = pieces.chain(between.flat_map(BTreeMap::values_mut));
        let differences = pieces.flat_map(|piece| &mut piece.differences);
        let undone = evidence.undone.iter_mut();
        let differences = differences.chain(undone.flat_map(|it| &mut it.difference));
        differences.for_each(|it| it.hide(hidden));
        // They're only there to be in a file again, and without the key, that would be another one.
        evidence.texts.retain(|_, text| !hidden.is_in(&**text));
        Self {
            top: name_of(top, top).into(),
            folder: match folder == top {
                true => String::new(),
                false => name_of(folder, top).into(),
            },
            evidence,
        }
    }

    /// The same for several turns of a session, one after the other. With each of them come its own ID and those of the
    /// turns after it that have no report.
    pub fn together(all: Vec<(Vec<PromptId>, Self)>) -> Self {
        let Some((_, last)) = all.last() else {
            return Self::default();
        };
        let (top, folder) = (last.top.clone(), last.folder.clone());
        let turns = all.into_iter().map(|(turns, report)| Known {
            turns,
            evidence: match report.top == top {
                true => report.evidence,
                // The session has moved, or there was no Git before.
                false => renamed(report.evidence, &|name| {
                    let path = path_of(name, report.top.as_ref());
                    name_of(&path, top.as_ref())
                }),
            },
        });
        Self {
            evidence: rules::together(turns.collect()),
            top,
            folder,
        }
    }
}

fn renamed(evidence: Evidence, new: &dyn Fn(&str) -> Name) -> Evidence {
    fn keys<T>(all: BTreeMap<Name, T>, new: &dyn Fn(&str) -> Name) -> BTreeMap<Name, T> {
        let all = all.into_iter();
        all.map(|(name, it)| (new(&name), it)).collect()
    }
    let mut evidence = evidence;
    evidence.files = keys(evidence.files, new);
    evidence.between = evidence.between.map(|all| keys(all, new));
    for checked in &mut evidence.checks {
        checked.since = checked.since.take().map(|all| keys(all, new));
    }
    for failed in &mut evidence.failed {
        failed.name = new(&failed.name);
    }
    for undone in &mut evidence.undone {
        undone.name = new(&undone.name);
    }
    evidence
}
