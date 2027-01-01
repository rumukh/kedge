//! What's different between two states of a file.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use sepulkit_tools::diff::Diff;

use crate::{
    rules::{Difference, Evidence, Piece, Seen},
    state::{File, Hash, State},
};

/// Everything of a turn together. All others are only counted.
const LARGEST: usize = 2 << 20;

/// Fills in what's different, as far as there's text to compare.
pub fn compare(evidence: &mut Evidence, seen: &Seen) {
    let texts = texts(seen);
    let mut size = 0;
    for piece in evidence.files.values_mut().flatten() {
        // An edit only knows the hashes. But maybe somebody has looked before that and after it.
        for state in [&mut piece.before, &mut piece.after].into_iter().flatten() {
            if state.text.is_none()
                && let Some(known) = state.hash.as_ref().and_then(|hash| texts.get(hash))
            {
                *state = (*known).clone();
            }
        }
        if let Some(difference) = difference(piece) {
            piece.differences = vec![difference];
        }
        for difference in &mut piece.differences {
            size += difference.text.as_ref().map_or(0, |text| text.len());
            if size > LARGEST {
                difference.text = None;
            }
        }
        // These were only there for this.
        for state in [&mut piece.before, &mut piece.after] {
            state.iter_mut().for_each(|file| file.text = None);
        }
    }
}

/// All that somebody has read, by its hash.
fn texts(seen: &Seen) -> HashMap<&Hash, &File> {
    fn hashes(file: &File) -> impl Iterator<Item = (&Hash, &File)> {
        let hashes = file.hash.iter().chain(&file.on_windows);
        hashes.map(move |hash| (hash, file))
    }
    let looks = seen.looks.iter();
    let changes = looks.flat_map(|look| look.changes.values());
    let states = changes.flat_map(|change| [&change.before, &change.after]);
    let edits = seen.edits.iter().chain(&seen.other_edits);
    let states = states.chain(edits.flat_map(|edit| [&edit.before, &edit.after]));
    let files = states.flatten().filter(|file| file.text.is_some());
    files.flat_map(hashes).collect()
}
fn difference(piece: &Piece) -> Option<Difference> {
    let (before, after) = (text(&piece.before)?, text(&piece.after)?);
    // Git's own form has other ends of lines than the disk, and nobody has changed those.
    let is_mixed = is_from_git(&piece.before) != is_from_git(&piece.after);
    let plain = |text: Arc<str>| match is_mixed && text.contains("\r\n") {
        true => Cow::Owned(text.replace("\r\n", "\n")),
        false => Cow::Owned(text.to_string()),
    };
    let (before, after): (Cow<str>, Cow<str>) = (plain(before), plain(after));
    let diff = Diff::new(before.as_bytes(), after.as_bytes());
    Some(Difference {
        added: diff.added as u64,
        removed: diff.removed as u64,
        text: diff.text.map(Into::into),
    })
}

/// A file that isn't there has no text, and that can be compared. `None` if nobody knows it.
fn text(state: &State) -> Option<Arc<str>> {
    match state {
        None => Some("".into()),
        Some(File { text, .. }) => text.clone(),
    }
}

fn is_from_git(state: &State) -> bool {
    state.as_ref().is_some_and(|it| it.on_windows.is_some())
}
