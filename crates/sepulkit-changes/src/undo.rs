//! Takes back what an agent has done in a file, or says why that isn't possible. This only decides it, and nothing in
//! here touches the disk.
//!
//! Three things never go away with it: what was there before the turn, what somebody else has done, and what has changed
//! since. If they can't be told apart, nothing happens.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use sepulkit_core::time::Timestamp;

use crate::{
    back::{Block, Section, Stop, Text, Why, sections, take_out},
    compare,
    contents::Contents,
    net::{Seen, seen},
    rules::{Evidence, Piece, Spot, Undone, Who},
    state::{File, State, is_same},
};

/// What somebody wants to have back as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// Everything that the agent has done in a file.
    File,
    Spot(Spot),
    /// What was taken back with this ID.
    Undone(Box<str>),
}

/// What should be at the place of the file.
#[derive(Clone, Debug)]
pub enum Goal {
    Content(Vec<u8>),
    /// Exactly this one, as it was once. If nobody has it, its text will do, if it has one.
    File(File, Option<Vec<u8>>),
    /// Nothing, because there was none before.
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub goal: Goal,
    /// What goes back with it. Empty if nobody can compare the file.
    pub spots: Vec<Spot>,
    pub puts_back: Option<Box<str>>,
}

/// Why nothing happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum No {
    /// It isn't certain that it was the agent.
    NotOwn,
    /// There's no such part.
    NotThere,
    /// It has gone back already.
    Done,
    /// The file is as it was before the turn.
    AsBefore,
    /// It has changed while these commands ran. Somebody else can have done some of that, also just before they began,
    /// because nobody has looked right then. So only the user can decide it.
    Ask(Vec<Box<str>>),
    /// Somebody has changed these lines since, or those next to them. They're counted from 0, as the file is now.
    Touched(Range<usize>),
    /// Something has changed since, and nobody can tell which one of several places it is now.
    Alike(Range<usize>),
    /// The file is gone.
    IsGone,
    /// The file was gone, and now there's another one.
    IsThere,
    /// It's a link, or it was one.
    IsLink,
    /// It has changed since, and nobody can compare it, because it isn't text or it's too large.
    NotText,
    /// Nobody knows what was in it.
    Unknown,
}

impl Plan {
    /// What's saved about it with the session, as soon as it's done. `before` and `after` are what's in the file, if
    /// it's there.
    pub fn done(
        self,
        id: &str,
        name: &str,
        at: Timestamp,
        [before, after]: [Option<&[u8]>; 2],
    ) -> Undone {
        let [before, after] = [before, after].map(|bytes| bytes.map(File::on_disk));
        let difference = compare::between(&before, &after);
        let without_text = |state: State| state.map(|file| File { text: None, ..file });
        Undone {
            id: id.into(),
            name: name.into(),
            at,
            spots: self.spots,
            puts_back: self.puts_back,
            before: without_text(before),
            after: without_text(after),
            difference,
            ..Undone::default()
        }
    }
}

/// What's taken back in a file at the moment.
pub fn undone<'a>(all: &'a [Undone], name: &str) -> impl Iterator<Item = &'a Undone> {
    let is_back = |id: &str| all.iter().any(|it| it.puts_back.as_deref() == Some(id));
    let all_of_it = all.iter().filter(move |it| *it.name == *name);
    all_of_it.filter(move |it| it.puts_back.is_none() && !is_back(&it.id))
}

/// The parts of what the turn says about a file that are taken back at the moment. `None` if it's all of it, and nobody
/// can compare it.
pub fn out<'a>(evidence: &'a Evidence, name: &str) -> Option<BTreeSet<&'a Spot>> {
    let mut out = BTreeSet::new();
    for it in undone(&evidence.undone, name).filter(|it| !it.is_within) {
        if it.spots.is_empty() {
            return None;
        }
        out.extend(&it.spots);
    }
    Some(out)
}

fn has_own(pieces: &[Piece]) -> bool {
    pieces.iter().any(|it| it.who.is_own())
}

/// How much of what the agent has done in a file is taken back at the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Back {
    Nothing,
    Some,
    Everything,
}

pub fn back(evidence: &Evidence, name: &str) -> Back {
    let Some(out) = out(evidence, name) else {
        return Back::Everything;
    };
    let pieces = evidence.files.get(name).map_or(&[][..], Vec::as_slice);
    if out.is_empty() {
        let is_it = |it: &Undone| !it.is_detour();
        return match undone(&evidence.undone, name).any(is_it) {
            true if has_own(pieces) => Back::Some,
            true => Back::Everything,
            false => Back::Nothing,
        };
    }
    let all = seen(pieces);
    let own = all.iter().enumerate().filter(|(_, it)| it.is_own(pieces));
    let mut own = own.flat_map(|(at, it)| parts(at, it));
    match own.all(|part| out.contains(&part.spot)) {
        true => Back::Everything,
        false => Back::Some,
    }
}

/// The part of the agent's work that has this line of the file, as the newest difference counts them from 1.
pub fn spot_at(evidence: &Evidence, name: &str, line: u64) -> Option<Spot> {
    let at = usize::try_from(line.checked_sub(1)?).ok()?;
    let pieces = evidence.files.get(name)?;
    let all = seen(pieces);
    let own = all.iter().enumerate().filter(|(_, it)| it.is_own(pieces));
    let mut parts = own.rev().flat_map(|(index, it)| parts(index, it));
    parts
        .find(|part| part.section.new.contains(&at))
        .map(|part| part.spot)
}

/// What was taken back with the change that has this line, as [`spot_at`] counts them, and how many changes that were. If
/// the turn has gone on since, none of its differences has that change any more. So then, the lines count as they were
/// right before somebody took it back.
pub fn undone_at<'a>(evidence: &'a Evidence, name: &str, line: u64) -> Option<(&'a Undone, usize)> {
    let at = usize::try_from(line.checked_sub(1)?).ok()?;
    let spot = spot_at(evidence, name, line);
    let changes = |it: &Undone| {
        if !it.is_within {
            let is_it = it.spots.contains(spot.as_ref()?);
            return is_it.then_some(it.spots.len());
        }
        let all = sections(it.difference.as_ref()?.text.as_deref()?)?;
        let is_it = all.iter().any(|it| it.old.contains(&at));
        is_it.then_some(all.len())
    };
    let all = undone(&evidence.undone, name).filter_map(|it| Some((it, changes(it)?)));
    all.last()
}

/// What has to become of a file. `now` is what's in it, and `None` if it isn't there. Everything about this turn has to be
/// in `contents` already.
pub fn decide(
    evidence: &Evidence,
    name: &str,
    what: &What,
    is_sure: bool,
    now: Option<&[u8]>,
    contents: &mut Contents,
) -> Result<Plan, No> {
    if let What::Undone(id) = what {
        let all = &evidence.undone;
        let it = all.iter().find(|it| it.id == *id && *it.name == *name);
        let it = it.ok_or(No::NotThere)?;
        let mut still = undone(all, name);
        let is_out = still.any(|still| still.id == it.id);
        return match is_out {
            true => put_back(it, now, contents),
            false => Err(No::Done),
        };
    }
    let pieces = evidence.files.get(name).map_or(&[][..], Vec::as_slice);
    if !has_own(pieces) {
        let was_undone = undone(&evidence.undone, name).next().is_some();
        return Err(if was_undone { No::Done } else { No::NotOwn });
    }
    let out = out(evidence, name).ok_or(No::Done)?;
    plan(pieces, what, &out, is_sure, now, contents)
}

/// The way back from that. It's the same, only the other way round.
fn put_back(undone: &Undone, now: Option<&[u8]>, contents: &mut Contents) -> Result<Plan, No> {
    let pieces = [Piece {
        who: Who::Edit,
        before: undone.before.clone(),
        after: undone.after.clone(),
        at: Some(undone.at),
        differences: undone.difference.clone().into_iter().collect(),
    }];
    let nothing = BTreeSet::new();
    let plan = plan(&pieces, &What::File, &nothing, true, now, contents)?;
    Ok(Plan {
        spots: Vec::new(),
        puts_back: Some(undone.id.clone()),
        ..plan
    })
}

/// A part of what the agent has done, and which pieces it's about.
struct Part {
    spot: Spot,
    section: Section,
    pieces: Range<usize>,
}

fn plan(
    pieces: &[Piece],
    what: &What,
    out: &BTreeSet<&Spot>,
    is_sure: bool,
    now: Option<&[u8]>,
    contents: &mut Contents,
) -> Result<Plan, No> {
    let (Some(first), Some(last)) = (pieces.first(), pieces.last()) else {
        return Err(No::NotOwn);
    };
    let mut states = pieces.iter().flat_map(|it| [&it.before, &it.after]);
    if states.any(|it| it.as_ref().is_some_and(|file| file.is_link)) {
        return Err(No::IsLink);
    }
    let all = seen(pieces);
    let mut wanted: Vec<Part> = match what {
        What::File => {
            let own = all.iter().enumerate().filter(|(_, it)| it.is_own(pieces));
            own.flat_map(|(at, it)| parts(at, it)).collect()
        }
        What::Spot(spot) => {
            let it = all.get(spot.difference).ok_or(No::NotThere)?;
            if !it.is_own(pieces) {
                return Err(No::NotOwn);
            }
            let parts = parts(spot.difference, it);
            parts.filter(|part| part.spot == *spot).collect()
        }
        What::Undone(_) => return Err(No::NotThere),
    };
    let is_whole = matches!(what, What::File);
    if !is_whole && wanted.is_empty() {
        return Err(No::NotThere);
    }
    let all_wanted = wanted.len();
    wanted.retain(|it| !out.contains(&it.spot));
    if all_wanted > 0 && wanted.is_empty() {
        return Err(No::Done);
    }
    let is_there = now.map(File::on_disk);
    if is_whole && is_same(&first.before, &is_there) {
        return Err(No::AsBefore);
    }

    // If nobody else has ever been there, it's the file from before the turn.
    let is_exact = is_whole
        && out.is_empty()
        && pieces.iter().all(|it| it.who.is_own())
        && is_same(&last.after, &is_there);
    let can_compare_all = |piece: &Piece| !piece.who.is_own() || can_compare(piece);
    let has_all = match is_whole {
        true => (is_exact || !wanted.is_empty()) && pieces.iter().all(can_compare_all),
        false => true,
    };
    let text = has_all.then(|| take_out_of(pieces, &all, &wanted, now, contents));
    let text = match text.unwrap_or(Err(No::NotText)) {
        Ok(text) => Some(text),
        // Then it doesn't matter what's in there.
        Err(No::NotText | No::Unknown) if is_exact => None,
        Err(why) => return Err(why),
    };
    let goal = goal(pieces, &wanted, text, is_exact, now.is_some(), contents);

    // People should only have to decide it if it works.
    let is_about = |at: usize| is_whole || wanted.iter().any(|it| it.pieces.contains(&at));
    let mut commands: Vec<Box<str>> = Vec::new();
    for (at, piece) in pieces.iter().enumerate() {
        if let Who::Command(name) = &piece.who
            && is_about(at)
            && !commands.contains(name)
        {
            commands.push(name.clone());
        }
    }
    if !is_sure && !commands.is_empty() {
        return Err(No::Ask(commands));
    }
    let spots = wanted.into_iter().map(|it| it.spot);
    Ok(Plan {
        goal,
        spots: spots.collect(),
        puts_back: None,
    })
}

fn parts(at: usize, it: &Seen) -> impl Iterator<Item = Part> {
    let all = it.difference.text.as_deref().and_then(sections);
    let pieces = it.pieces.clone();
    all.into_iter().flatten().map(move |section| Part {
        spot: Spot {
            difference: at,
            head: section.head.clone(),
        },
        section,
        pieces: pieces.clone(),
    })
}

fn can_compare(piece: &Piece) -> bool {
    let mut all = piece.differences.iter();
    !piece.differences.is_empty() && all.all(|it| it.text.is_some())
}

/// The text of the file without the wanted parts.
fn take_out_of(
    pieces: &[Piece],
    all: &[Seen],
    wanted: &[Part],
    now: Option<&[u8]>,
    contents: &mut Contents,
) -> Result<Text, No> {
    match (pieces.last().map(|it| it.after.is_some()), now) {
        (Some(true), None) => return Err(No::IsGone),
        (Some(false), Some(_)) => return Err(No::IsThere),
        _ => {}
    }
    let now = match now {
        Some(bytes) => Text::new(bytes).ok_or(No::NotText)?,
        None => Text::nothing(),
    };
    // Everything that the file was since the first one of them, and which of these states each difference starts from.
    let (mut states, mut starts) = (Vec::new(), BTreeMap::new());
    let mut add = |text: &Text| {
        if !states.last().is_some_and(|it: &Text| it.is_same(text)) {
            // Their lines may end in the way of another time, or of Git.
            states.push(text.clone().with_any_ends());
        }
        states.len() - 1
    };
    let first = wanted.iter().map(|it| it.pieces.start).min();
    let mut at = first.unwrap_or_default();
    while let Some(piece) = pieces.get(at) {
        let mut text = contents.of(&piece.before).ok_or(No::Unknown)?;
        let mut from = add(&text);
        let mut next = at + 1;
        let here = all.iter().enumerate();
        let mut here = here.filter(|(_, it)| it.pieces.start == at).peekable();
        while let Some((index, it)) = here.next() {
            starts.insert(index, from);
            let difference = it.difference.text.as_deref().ok_or(No::NotText)?;
            next = it.pieces.end;
            text = match it.difference.hides_key() {
                false => text.after(difference, false),
                // What stands for the key isn't in the file. But maybe somebody has all of it.
                true if here.peek().is_none() && can_compare(piece) => {
                    contents.of(&pieces[next - 1].after)
                }
                true => None,
            }
            .ok_or(No::Unknown)?;
            from = add(&text);
        }
        if !can_compare(piece) {
            add(&contents.of(&piece.after).ok_or(No::Unknown)?);
        }
        at = next;
    }
    states.push(now);
    let mut steps: BTreeMap<usize, Vec<Block>> = BTreeMap::new();
    for Part { spot, section, .. } in wanted {
        let from = starts.get(&spot.difference).ok_or(No::Unknown)?;
        let blocks = section.blocks.iter().cloned();
        steps.entry(*from).or_default().extend(blocks);
    }
    let steps: Vec<_> = steps.into_iter().collect();
    take_out(&states, &steps).map_err(|Stop { why, lines }| match why {
        Why::Touched => No::Touched(lines),
        Why::Alike => No::Alike(lines),
    })
}

/// `text` is what's left. `is_exact` says that it's the same as before the first piece, and `is_there` whether there's a
/// file now.
fn goal(
    pieces: &[Piece],
    wanted: &[Part],
    text: Option<Text>,
    is_exact: bool,
    is_there: bool,
    contents: &mut Contents,
) -> Goal {
    let before = &pieces[0].before;
    let Some(text) = text else {
        return match before {
            Some(file) => Goal::File(file.clone(), None),
            None => Goal::Nothing,
        };
    };
    // If nobody else has made it, there's no file either as soon as nothing is left of it.
    let is_new = |it: &Piece| it.before.is_none() && it.after.is_some();
    let was_made = pieces.iter().rposition(is_new);
    let is_wanted = |at: usize| is_exact || wanted.iter().any(|it| it.pieces.contains(&at));
    if before.is_none() && text.is_empty() && was_made.is_some_and(is_wanted) {
        return Goal::Nothing;
    }
    let content = text.bytes();
    if is_there {
        // The ends of lines aren't in any difference. But if it's the same as before, people get exactly that.
        let exact = before.as_ref().filter(|_| is_exact);
        let exact = exact.and_then(|file| text.exactly(file));
        return Goal::Content(exact.map_or(content, |it| it.bytes()));
    }
    let mut states = pieces.iter().flat_map(|it| [&it.before, &it.after]);
    let is_it = |state: &&State| {
        let known = state.is_some().then(|| contents.of(state)).flatten();
        known.is_some_and(|known| known.is_same(&text))
    };
    match states.find(is_it) {
        Some(Some(file)) => Goal::File(file.clone(), Some(content)),
        _ => Goal::Content(content),
    }
}
