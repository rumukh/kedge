//! What's different between two states of a file.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use sepulkit_tools::diff::Diff;

use crate::{
    back::Text,
    look::{Looks, Name},
    rules::{Difference, Evidence, Piece, Seen},
    state::{File, Hash, State, is_same},
};

/// Everything of a turn together. All others are only counted.
const LARGEST: usize = 2 << 20;

/// The same for the texts that files had before. Without its text, nobody can take back anything in a file as soon as
/// somebody else has changed it.
const LARGEST_TEXTS: usize = 1 << 20;
const LARGEST_TEXT: usize = 200_000;

/// What was in each file at the end of the last turn that has changed it. From what's saved with the session, everybody
/// can find out what that was.
pub type Ends = BTreeMap<Name, Hash>;

/// Fills in what's different, as far as there's text to compare.
pub fn compare(evidence: &mut Evidence, seen: &Seen, ends: &Ends) {
    let texts = texts(seen);
    let mut size = 0;
    for pieces in evidence.files.values_mut() {
        // An edit only knows the hashes. But maybe somebody has looked before that and after it.
        let states = pieces
            .iter_mut()
            .flat_map(|it| [&mut it.before, &mut it.after]);
        for state in states.flatten() {
            if state.text.is_none()
                && let Some(known) = state.hash.as_ref().and_then(|hash| texts.get(hash))
            {
                *state = (*known).clone();
            }
        }
        add_texts(pieces);
    }
    for piece in evidence.files.values_mut().flatten() {
        if let Some(difference) = difference(piece) {
            piece.differences = vec![difference];
        }
        for difference in &mut piece.differences {
            size += difference.text.as_ref().map_or(0, |text| text.len());
            if size > LARGEST {
                difference.text = None;
            }
        }
    }
    keep_texts(evidence, seen, ends);
    for piece in evidence.files.values_mut().flatten() {
        // These were only there for this.
        for state in [&mut piece.before, &mut piece.after] {
            state.iter_mut().for_each(|file| file.text = None);
        }
    }
}

/// An edit says what's different. So from one of its texts, the other one follows, also if nobody has read the file there.
fn add_texts(pieces: &mut [Piece]) {
    // First from the beginning on, and then back from the end.
    for at in 0..pieces.len() {
        if at > 0 {
            take_text(&pieces[at - 1].after.clone(), &mut pieces[at].before);
        }
        let Piece {
            before,
            after,
            differences,
            ..
        } = &mut pieces[at];
        add_text(before, after, differences, false);
    }
    for at in (0..pieces.len()).rev() {
        if let Some(next) = pieces.get(at + 1) {
            take_text(&next.before.clone(), &mut pieces[at].after);
        }
        let Piece {
            before,
            after,
            differences,
            ..
        } = &mut pieces[at];
        add_text(after, before, differences, true);
    }
}

fn take_text(from: &State, to: &mut State) {
    let is_it = is_same(from, to);
    if let (Some(from), Some(to)) = (from, to)
        && is_it
        && to.text.is_none()
        && from.text.is_some()
    {
        *to = from.clone();
    }
}

fn add_text(from: &State, to: &mut State, differences: &[Difference], goes_back: bool) {
    let Some(file) = to.as_mut().filter(|file| file.text.is_none()) else {
        return;
    };
    let Some(text) = text(from).filter(|_| !differences.is_empty()) else {
        return;
    };
    let mut steps: Vec<&Difference> = differences.iter().collect();
    if goes_back {
        steps.reverse();
    }
    let mut steps = steps.into_iter();
    let found = steps.try_fold(Text::new(text.as_bytes()), |text, step| {
        Some(text?.after(step.text.as_deref()?, goes_back))
    });
    let found = found.flatten().and_then(|text| text.exactly(file));
    let found = found.and_then(|text| String::from_utf8(text.bytes()).ok());
    file.text = found.map(Into::into);
}

/// Keeps what was in files before the turn, unless a commit or an earlier turn has it. What Git ignores may be a secret,
/// so that isn't kept.
fn keep_texts(evidence: &mut Evidence, seen: &Seen, ends: &Ends) {
    let (looks, mut size) = (Looks(&seen.looks), 0);
    for (name, pieces) in &mut evidence.files {
        let is_own = pieces.iter().any(|piece| piece.who.is_own());
        let Some(Piece { before, .. }) = pieces.first_mut().filter(|_| is_own) else {
            continue;
        };
        // Without Git, nobody has looked.
        let at_first = seen.looks.first().and_then(|_| looks.state(0, name));
        let in_commit = at_first.is_some_and(|it| is_from_git(it) && is_same(it, before));
        let Some(File {
            hash: Some(hash),
            on_windows: None,
            text: Some(text),
            in_commit: is_noted,
            ..
        }) = before
        else {
            continue;
        };
        *is_noted = in_commit;
        let is_known = in_commit || ends.get(name) == Some(hash) || !looks.knows(name);
        if !is_known && text.len() <= LARGEST_TEXT && size + text.len() <= LARGEST_TEXTS {
            size += text.len();
            evidence.texts.insert(hash.clone(), (&**text).into());
        }
    }
}

/// Takes note of what's in files at the end of a turn, once that's saved with the session.
pub fn add_ends(ends: &mut Ends, evidence: &Evidence) {
    for (name, pieces) in &evidence.files {
        let can_follow = |piece: &Piece| {
            let mut all = piece.differences.iter();
            !piece.differences.is_empty() && all.all(|it| it.text.is_some() && !it.hides_key())
        };
        let begins = pieces.first().and_then(|piece| piece.before.as_ref());
        let is_known = begins.is_none_or(|file| {
            let has =
                |hash: &Hash| evidence.texts.contains_key(hash) || ends.get(name) == Some(hash);
            let is_in_git = file.in_commit || file.on_windows.is_some();
            is_in_git || file.hash.as_ref().is_some_and(has)
        });
        let end = pieces.last().and_then(|piece| piece.after.as_ref());
        let end = end.and_then(|file| file.hash.clone());
        match end.filter(|_| is_known && pieces.iter().all(can_follow)) {
            Some(end) => drop(ends.insert(name.clone(), end)),
            None => drop(ends.remove(name)),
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
    between(&piece.before, &piece.after)
}

/// What's different in two states, if both have their texts.
pub fn between(before: &State, after: &State) -> Option<Difference> {
    // Git's own form has other ends of lines than the disk, and nobody has changed those.
    let is_mixed = is_from_git(before) != is_from_git(after);
    let (before, after) = (text(before)?, text(after)?);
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
