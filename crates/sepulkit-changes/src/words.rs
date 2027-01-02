//! What people get to see of it: one line at the end of a turn, and everything behind that.
//!
//! All clients show the same sentences, so they're made here. Names of files and programs in them are in `` ` ``.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use ahp_types::state::ContentRef;
use sepulkit_link::changes::{self, ChangedFile, Changes, Tone};

use crate::{
    kinds::is_test,
    look::Name,
    net::{seen, steps},
    rules::{
        Blind, Check, Checked, Difference, Evidence, Gap, Piece, Place, Since, Spot, Undone, Who,
    },
    state::{Hash, State, is_same},
    undo::{Back, No, back, undone},
};

/// The line at the end of a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// What has happened to files.
    pub title: String,
    /// Everything else. It can be empty.
    pub note: String,
    /// A check or an edit has failed, and nothing has made up for that.
    pub has_failed: bool,
}

/// What a list needs to know about the place that it's about.
pub struct Surroundings<'a> {
    /// The top of the project, with `/`.
    pub top: &'a str,
    /// The folder of the session from there on. Empty if it's the same.
    pub folder: &'a str,
    /// Where the output of a call is.
    pub output: &'a dyn Fn(&str) -> Option<ContentRef>,
    /// Whether somebody can take something of it back. That's only possible for a single turn.
    pub can_undo: bool,
}

/// How many names a sentence has at most. All others are counted.
const MOST_NAMES: usize = 2;

/// A line with more letters than this is hard to read. So what's less important is only in the list then.
const LONG_LINE: usize = 140;

/// How many files a list names for a check.
const MOST_SINCE: usize = 20;

/// How many files a list has. Nobody reads more, and a client has to show them.
const MOST_FILES: usize = 1_000;

/// `None` if there's nothing to say. What others have changed isn't worth a line.
pub fn line(evidence: &Evidence) -> Option<Line> {
    let evidence = &after_undone(evidence);
    let names = Names::of(evidence);
    let own = evidence.own();
    let maybe = evidence.maybe_own().count();
    let mut parts = Vec::new();
    if !own.is_empty() {
        let changed = match evidence.blind {
            Some(_) => "edited",
            None => "changed",
        };
        let more = match maybe {
            0 => String::new(),
            more => format!(", maybe {} more", number(more as u64)),
        };
        let sum = Sum::of(own.iter().map(|(_, pieces)| pieces.as_slice()), true);
        parts.push(format!(
            "{} {changed}{}{more}",
            files(own.len()),
            sum.shown()
        ));
    } else if maybe > 0 {
        parts.push(format!("{} changed, maybe by this turn", files(maybe)));
    }
    for (name, count) in evidence.brought() {
        parts.push(format!(
            "{} brought changes in {}",
            code(name),
            files(count)
        ));
    }
    let failed = evidence.failed.iter().filter(|it| !it.was_changed_later);
    let failed: Vec<&str> = failed.map(|it| &*it.name).collect();
    let latest = latest(evidence);
    let about_undone = about_undone(evidence, &names);
    let mut misses_some = evidence.blind.is_none() && evidence.gaps.iter().any(Gap::hides_changes);
    if parts.is_empty() {
        let has_checks = !evidence.checks.is_empty() || !unfinished(evidence).is_empty();
        if failed.is_empty() && !has_checks && !misses_some && about_undone.is_none() {
            return None;
        }
        let nothing = match (evidence.blind, evidence.files.is_empty()) {
            _ if std::mem::take(&mut misses_some) => "Nobody could look at what has changed",
            (Some(_), _) => "Nothing edited",
            (None, true) => "Nothing changed",
            (None, false) => "Nothing changed by this turn",
        };
        parts.push(nothing.into());
    }
    if !failed.is_empty() {
        let edits = count(failed.len() as u64, "edit", "edits");
        let mut unique: Vec<&str> = Vec::new();
        for name in &failed {
            if !unique.contains(name) {
                unique.push(name);
            }
        }
        parts.push(format!(
            "{edits} failed: {}",
            names.list(&unique, MOST_NAMES)
        ));
    }
    let (about_checks, one_has_failed) = about_checks(evidence, &latest, &names, !own.is_empty());
    parts.extend(about_checks);
    let is_new = |name: &&&str| {
        !latest
            .iter()
            .any(|it| it.runs_again && it.has_failed() && *it.check.name == ***name)
    };
    let unfinished = unfinished(evidence);
    let unfinished: Vec<String> = unfinished
        .iter()
        .filter(is_new)
        .map(|name| code(name))
        .collect();
    if !unfinished.is_empty() {
        let shown = &unfinished[..unfinished.len().min(MOST_NAMES)];
        parts.push(format!("no result of {} yet", and(shown)));
    }
    if evidence.blind.is_some_and(|why| why != Blind::Chat) {
        parts.push("without Git, nobody sees other changes".into());
    }
    if misses_some {
        parts.push("some changes may be missing".into());
    }
    if let Some(about_undone) = about_undone {
        parts.insert(1, about_undone);
    }
    if let Some(about_tests) = about_tests(own.len(), changed_tests(&own).len()) {
        // With what's between them.
        let length = |part: &String| part.chars().count() + 3;
        if parts.iter().map(length).sum::<usize>() + length(&about_tests) <= LONG_LINE {
            parts.insert(1, about_tests);
        }
    }
    Some(Line {
        title: parts.remove(0),
        note: parts.join(" · "),
        has_failed: !failed.is_empty() || one_has_failed,
    })
}

/// The same, and a check that ran before somebody has taken something back says nothing about what's there now.
fn after_undone(evidence: &Evidence) -> Cow<'_, Evidence> {
    let mut ends: BTreeMap<&Name, [&State; 2]> = BTreeMap::new();
    for it in evidence.undone.iter().filter(|it| !it.is_within) {
        let ends = ends.entry(&it.name).or_insert([&it.before, &it.after]);
        ends[1] = &it.after;
    }
    ends.retain(|_, [before, after]| !is_same(before, after));
    if ends.is_empty() {
        return Cow::Borrowed(evidence);
    }
    let mut now = evidence.clone();
    let mut known = BTreeSet::new();
    for Checked { check, since } in now.checks.iter_mut().rev() {
        let is_last = known.insert((&check.name, &check.place));
        let Some(since) = since.as_mut() else {
            continue;
        };
        // Of all others, it only matters whether there was something.
        if is_last || since.is_empty() {
            let most = if is_last { usize::MAX } else { 1 };
            since.extend(ends.keys().take(most).map(|name| ((*name).clone(), true)));
        }
    }
    Cow::Owned(now)
}

/// What somebody has taken back.
fn about_undone(evidence: &Evidence, names: &Names) -> Option<String> {
    let files: BTreeSet<&str> = evidence.undone.iter().map(|it| &*it.name).collect();
    let with = |wanted: Back| -> Vec<&str> {
        let files = files.iter().copied();
        files
            .filter(|name| back(evidence, name) == wanted)
            .collect()
    };
    let called = |all: &[&str]| match all.len() {
        0..=MOST_NAMES => names.list(all, MOST_NAMES),
        many => self::files(many),
    };
    let (whole, some) = (with(Back::Everything), with(Back::Some));
    let was = |count: usize| if count == 1 { "was" } else { "were" };
    let parts = if some.len() == 1 { "a part" } else { "parts" };
    Some(match (whole.len(), some.len()) {
        (0, 0) => return None,
        (count, 0) => format!("{} {} taken back", called(&whole), was(count)),
        (0, count) => format!("{parts} of {} {} taken back", called(&some), was(count)),
        (count, _) => format!(
            "{} {} taken back, and {parts} of {}",
            called(&whole),
            was(count),
            called(&some)
        ),
    })
}

/// An agent can also make a test pass by changing that one. So the line says how many of the files are tests that were
/// there before.
fn about_tests(files: usize, tests: usize) -> Option<String> {
    let is = if tests == 1 {
        "is an existing test"
    } else {
        "are existing tests"
    };
    Some(match (files, tests) {
        (_, 0) => return None,
        (1, 1) => "it's an existing test".into(),
        (2, 2) => format!("both of them {is}"),
        (all, tests) if all == tests => format!("all of them {is}"),
        (_, tests) => format!("{} of them {is}", number(tests as u64)),
    })
}

/// The tests among these files that were there before the turn, and in which lines are different or gone now. If there are
/// only new lines, everything still counts that was there.
fn changed_tests<'a>(own: &[(&'a Name, &'a Vec<Piece>)]) -> BTreeSet<&'a Name> {
    let new = own.iter().filter_map(|(_, pieces)| {
        let is_new = pieces.first()?.before.is_none();
        let now = pieces.last()?.after.as_ref().filter(|_| is_new)?;
        now.hash.as_ref()
    });
    let new: BTreeSet<&Hash> = new.collect();
    let is_it = |(name, pieces): &&(&Name, &Vec<Piece>)| {
        let before = pieces.first().and_then(|piece| piece.before.as_ref());
        let Some(before) = before.filter(|_| is_test(name)) else {
            return false;
        };
        let is_gone = pieces.last().is_some_and(|piece| piece.after.is_none());
        let mut known = before.hashes();
        if is_gone && known.any(|hash| new.contains(hash)) {
            // It only has another name or another folder now.
            return false;
        }
        let sum = Sum::of([pieces.as_slice()].into_iter(), true);
        sum.removed > 0 || sum.unknown > 0
    };
    own.iter().filter(is_it).map(|(name, _)| *name).collect()
}

/// The part of the line that's about checks, and whether one has failed.
fn about_checks(
    evidence: &Evidence,
    latest: &[Latest],
    names: &Names,
    has_changes: bool,
) -> (Option<String>, bool) {
    let (now, old): (Vec<&Latest>, Vec<&Latest>) =
        latest.iter().partition(|it| it.nothing_has_changed());
    let called = |list: &[&Latest]| {
        let all: Vec<String> = list.iter().take(MOST_NAMES).map(|it| it.called()).collect();
        and(&all)
    };
    let passed = |it: &&&Latest| it.check.code == Some(0) && it.check.tests != Some(0);
    let good: Vec<&Latest> = now.iter().filter(passed).copied().collect();
    let has_failed = |it: &&&Latest| it.has_failed();
    let bad: Vec<&Latest> = now.iter().filter(has_failed).copied().collect();
    // A larger one that has passed after that settles a smaller one.
    let is_settled = |it: &Latest| good.iter().any(|good| is_larger(good.check, it.check));
    let open = old.iter().filter(has_failed).filter(|it| !is_settled(it));
    let (again, open): (Vec<&Latest>, Vec<&Latest>) = open.copied().partition(|it| it.runs_again);
    let lost = latest.iter().find(|it| it.is_open);
    let mut parts = Vec::new();
    if !bad.is_empty() {
        parts.push(format!("then {} failed", called(&bad)));
    }
    if !again.is_empty() {
        parts.push(format!(
            "{} failed, and there's no result of the next run yet",
            called(&again)
        ));
    }
    if !open.is_empty() {
        let since = match open.len() {
            _ if open.iter().any(|it| it.since.is_none()) => "nobody knows what has changed since",
            1 => "it hasn't run since the last change",
            _ => "they haven't run since the last change",
        };
        parts.push(format!("{} failed, and {since}", called(&open)));
    }
    if let Some(lost) = lost {
        parts.push(format!("{} {}", lost.called(), lost.ended()));
    }
    if !parts.is_empty() {
        return (Some(parts.join(" · ")), true);
    }
    if !good.is_empty() {
        let shown = &good[..good.len().min(MOST_NAMES)];
        let mut text = match shown.iter().any(|it| it.tries > 1) || shown.len() == 1 {
            true => {
                let each = shown
                    .iter()
                    .map(|it| format!("{} {}", it.called(), it.ended()));
                format!("then {}", and(&each.collect::<Vec<_>>()))
            }
            false => format!("then {} passed", called(shown)),
        };
        if good.len() > shown.len() {
            text += &format!(", and {} more", good.len() - shown.len());
        }
        let test = old.iter().find(|it| it.check.is_test);
        if let Some(test) = test.filter(|_| !good.iter().any(|it| it.check.is_test)) {
            text += &format!(", but {} ran before the last change", test.called());
        }
        return (Some(text), false);
    }
    if let Some(now) = now.first() {
        return (
            Some(format!("then {} {}", now.called(), now.ended())),
            false,
        );
    }
    if let Some(old) = old.first() {
        let since = match old.since {
            None => "nobody knows what has changed since".into(),
            Some(since) => names.changed(since, 1),
        };
        let text = format!("{} {}, but {since}", old.called(), old.ended());
        return (Some(text), false);
    }
    let is_chat = evidence.blind == Some(Blind::Chat);
    if !has_changes || is_chat || !unfinished(evidence).is_empty() {
        return (None, false);
    }
    let away = evidence
        .checks
        .iter()
        .rfind(|it| it.check.place == Place::Elsewhere);
    let text = match away {
        Some(it) => {
            let name = code(&it.check.name);
            format!("no check seen here, but {name} ran in another folder")
        }
        None => "no check seen".into(),
    };
    (Some(text), false)
}

/// What the agent has changed in all files together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Total {
    pub files: u64,
    pub added: u64,
    pub removed: u64,
}

pub fn total(evidence: &Evidence) -> Total {
    let own = evidence.own();
    let sum = Sum::of(own.iter().map(|(_, pieces)| pieces.as_slice()), true);
    Total {
        files: own.len() as u64,
        added: sum.added,
        removed: sum.removed,
    }
}

/// Everything behind the line.
pub fn list(evidence: &Evidence, around: &Surroundings) -> Changes {
    let evidence = &after_undone(evidence);
    let names = Names::of(evidence);
    let mut list = Changes::default();
    let mut failed: BTreeMap<&Name, bool> = BTreeMap::new();
    for it in &evidence.failed {
        *failed.entry(&it.name).or_default() |= !it.was_changed_later;
    }
    // What Git has brought comes before everything that's less certain.
    let mut others = (Vec::new(), Vec::new());
    let tests = changed_tests(&evidence.own());
    // If the turn has gone on after that, nothing may be left of what was taken back.
    let gone = evidence.undone.iter().map(|it| (&it.name, &[][..]));
    let mut files: BTreeMap<&Name, &[Piece]> = gone.collect();
    files.extend(
        evidence
            .files
            .iter()
            .map(|(name, pieces)| (name, &pieces[..])),
    );
    for (name, pieces) in files {
        let undone = shown_undone(evidence, name);
        if pieces.is_empty() && undone.is_empty() {
            continue;
        }
        let is_own = pieces.iter().any(|piece| piece.who.is_own());
        let is_brought = pieces.iter().any(|piece| matches!(piece.who, Who::Git(_)));
        let mut file = changed_file(around.name(name), pieces, is_own);
        if tests.contains(name) {
            let after = if file.note.is_empty() { "" } else { ", " };
            file.note = format!("existing test{after}{}", file.note);
        }
        let mut add = |note: &str| {
            let before = if file.note.is_empty() { "" } else { ", " };
            file.note += &format!("{before}{note}");
        };
        let back = back(evidence, name);
        match back {
            Back::Nothing => {}
            Back::Some => add("a part was taken back"),
            Back::Everything => add("taken back"),
        }
        if is_own && failed.remove(name) == Some(true) {
            add("an edit failed");
            file.tone = Tone::Failed;
        }
        let is_lost = has_key(evidence, name) && needs_lines(pieces);
        file.can_undo = around.can_undo && is_own && back != Back::Everything && !is_lost;
        for it in file.differences.iter_mut().filter(|_| !around.can_undo) {
            it.can_undo = false;
        }
        file.undone = undone;
        match (is_own || !file.undone.is_empty(), is_brought) {
            (true, _) => list.files.push(file),
            (false, true) => others.0.push(file),
            (false, false) => others.1.push(file),
        }
    }

    for (name, counts) in failed {
        list.files.push(ChangedFile {
            name: around.name(name),
            note: "an edit failed".into(),
            tone: if counts { Tone::Failed } else { Tone::Quiet },
            ..ChangedFile::default()
        });
    }
    list.others = [others.0, others.1].concat();
    let all = list.files.len() + list.others.len();
    list.files.truncate(MOST_FILES);
    list.others.truncate(MOST_FILES - list.files.len());
    if all > MOST_FILES {
        let all = number(all as u64);
        list.notes.push(format!(
            "This list only has the first {} of {all} files.",
            number(MOST_FILES as u64)
        ));
    }
    let unfinished = unfinished(evidence).into_iter();
    list.checks.extend(unfinished.map(|name| changes::Check {
        name: in_one_line(name),
        note: "no result yet".into(),
        tone: Tone::Warning,
        ..changes::Check::default()
    }));
    for it in latest(evidence) {
        list.checks
            .push(it.shown(&names, evidence.blind.is_some(), around));
    }
    let blind = evidence.blind.map(|why| match why {
        Blind::Chat => "Nobody knows what commands have changed in the folder of this chat.",
        Blind::NoRepository => {
            "This folder has no Git, so nobody knows what commands have changed in it."
        }
        Blind::FarAway => {
            "This folder is on another computer, so nobody knows what commands have changed in it."
        }
        Blind::Settings => {
            "Git has settings for this folder that could start a program, so Sepulkit doesn't ask it. Nobody knows what \
             commands have changed in there."
        }
        Blind::Failed => {
            "Git can't say anything about this folder, so nobody knows what commands have changed in it."
        }
    });
    list.notes.extend(blind.map(str::to_owned));
    list.notes.extend(gaps(&evidence.gaps));
    let away = evidence.checks.iter().map(|it| &it.check);
    let away = away.filter(|check| check.place == Place::Elsewhere);
    let away: BTreeSet<String> = away.map(|check| code(&check.name)).collect();
    if !away.is_empty() {
        let they = if away.len() == 1 {
            "it says"
        } else {
            "they say"
        };
        let away: Vec<String> = away.into_iter().collect();
        list.notes.push(format!(
            "This ran in another folder, so {they} nothing about this one: {}.",
            away.join(", ")
        ));
    }
    list
}

/// What somebody can put back in this file.
fn shown_undone(evidence: &Evidence, name: &str) -> Vec<changes::Undone> {
    let all = undone(&evidence.undone, name).filter(|it| !it.is_detour());
    let all = all.map(|it| changes::Undone {
        id: it.id.to_string(),
        parts: match it.is_within {
            true => Vec::new(),
            false => it.spots.iter().map(part).collect(),
        },
    });
    all.collect()
}

fn part(spot: &Spot) -> changes::Part {
    changes::Part {
        difference: spot.difference,
        head: spot.head.to_string(),
    }
}

/// What people hear after somebody has taken something back. If they haven't said which turn they mean, `is_last` lets
/// them know which one it was.
pub fn done(evidence: &Evidence, undone: &Undone, is_last: bool) -> String {
    let file = code(Names::of(evidence).short(&undone.name));
    let is_there = |state: &State| state.is_some();
    let is_one = || {
        let mut all = evidence.undone.iter();
        let original = all.find(|it| Some(&it.id) == undone.puts_back.as_ref());
        original.is_some_and(|it| it.spots.len() == 1)
    };
    match (is_there(&undone.before), is_there(&undone.after)) {
        (true, false) if undone.puts_back.is_none() => {
            format!("Took back {file}. It was new, so it's gone now.")
        }
        (true, false) => format!("{file} is gone again."),
        (false, _) => format!("{file} is back."),
        _ if undone.puts_back.is_some() => match is_last {
            true if is_one() => format!("Put back one change in {file}."),
            true => format!("Put back what was taken back in {file} the last time."),
            false => format!("Put back what was taken back in {file}."),
        },
        _ if back(evidence, &undone.name) == Back::Everything => match is_last {
            true => format!("Took back what the agent had changed in {file} the last time."),
            false => format!("Took back everything that this turn had changed in {file}."),
        },
        _ => match undone.spots.len() {
            1 => format!("Took back one change in {file}."),
            many => format!("Took back {} changes in {file}.", number(many as u64)),
        },
    }
}

/// What the agent hears of it if the user has done that. `file` is the name that the agent knows.
pub fn note(evidence: &Evidence, undone: &Undone, file: &str) -> String {
    /// It can also read the file.
    const LONGEST: usize = 2_000;
    let file = code(file);
    let puts_back = undone.puts_back.is_some();
    match (&undone.before, &undone.after) {
        (Some(_), None) if puts_back => {
            return format!(
                "The user has put back that you've deleted {file}, so it's gone again."
            );
        }
        (Some(_), None) => {
            return format!(
                "You've made {file}, and the user has taken that back. So it's gone now."
            );
        }
        (None, _) if puts_back => {
            return format!("The user has put {file} back, so what you've made is there again.");
        }
        (None, _) => {
            return format!(
                "You've deleted {file}, and the user has taken that back. So it's there again."
            );
        }
        _ => {}
    }
    let mut all = evidence.undone.iter();
    let original = all.find(|it| Some(&it.id) == undone.puts_back.as_ref());
    let who = match original.is_some_and(|it| it.by_agent) {
        true => "you",
        false => "they",
    };
    let what = match back(evidence, &undone.name) {
        _ if puts_back => format!(
            "The user has put back a change of yours in {file} that {who} had taken back before."
        ),
        Back::Everything => format!("The user has taken back what you've changed in {file}."),
        _ => format!("The user has taken back a part of what you've changed in {file}."),
    };
    let more = match puts_back {
        true => "",
        false => " Don't make the same change again unless they want that.",
    };
    let difference = undone.difference.as_ref().and_then(|it| it.text.as_deref());
    match difference.filter(|text| text.len() <= LONGEST) {
        Some(text) => format!(
            "{what}{more} This is what's different now:\n\n{}",
            text.trim_end()
        ),
        None => format!("{what}{more} So read it again before you go on with it."),
    }
}

/// Whether a key is in what has changed there, or in what was taken back. Then the list doesn't say exactly what was in
/// the file.
fn has_key(evidence: &Evidence, name: &str) -> bool {
    let pieces = evidence.files.get(name).into_iter().flatten();
    let undone = undone(&evidence.undone, name).flat_map(|it| &it.difference);
    let mut all = pieces.flat_map(|it| &it.differences).chain(undone);
    all.any(Difference::hides_key)
}

/// Whether nobody can take back anything without the lines that have changed. If only the agent was there, a new file just
/// has to go, and if it's gone, the safety net mostly has it as a whole.
fn needs_lines(pieces: &[Piece]) -> bool {
    let was_there = pieces.first().is_some_and(|it| it.before.is_some());
    let is_there = pieces.last().is_some_and(|it| it.after.is_some());
    let is_alone = pieces.iter().all(|it| it.who.is_own());
    was_there && is_there || !is_alone
}

/// Why nobody has taken anything back in this file.
pub fn why_not(evidence: &Evidence, name: &str, why: &No) -> String {
    let file = code(Names::of(evidence).short(name));
    let lines = |lines: &Range<usize>| match lines.len() {
        0 if lines.start == 0 => "at its beginning".into(),
        0 => format!("after line {}", number(lines.start as u64)),
        1 => format!("in line {}", number(lines.end as u64)),
        _ => format!(
            "in lines {}–{}",
            number(lines.start as u64 + 1),
            number(lines.end as u64)
        ),
    };
    match why {
        No::NotOwn => format!(
            "It isn't certain that the agent has changed {file} in this turn, so that can't be taken back."
        ),
        No::NotThere => format!("There's no such change in {file}."),
        No::Done => "That's done already.".into(),
        No::AsBefore => format!("{file} is already as it was before the agent changed it."),
        No::Ask(commands) => {
            let commands: Vec<String> = commands.iter().map(|name| code(name)).collect();
            format!(
                "{file} has changed while {} ran, or just before that. So some of this can be from somebody else, and \
                 that would be taken back, too.",
                and(&commands)
            )
        }
        No::Touched(at) => format!(
            "Somebody has changed {file} {} since. So this can't be taken back without that.",
            lines(at)
        ),
        No::Alike(at) => format!(
            "{file} has changed since, and more than one place in it looks like the one {}. So nobody can tell which \
             one it was.",
            lines(at)
        ),
        No::IsGone => format!("{file} isn't there any more."),
        No::IsThere => format!("Somebody has made another {file} since."),
        No::IsLink => format!(
            "{file} is a link, or it's in a folder that is one. So Sepulkit doesn't change it."
        ),
        No::NotText | No::Unknown if has_key(evidence, name) => format!(
            "Sepulkit can't bring this back, because there's a key in these lines of {file}, and it never saves keys."
        ),
        No::NotText => format!(
            "{file} has changed since, and Sepulkit doesn't know which lines are from the agent, because it isn't text \
             or it's too large."
        ),
        No::Unknown => format!("Sepulkit doesn't know any more what was in {file}."),
    }
}

/// The name of a file that people call like this: as in the list, with its whole path, or only with the end of it. If
/// it isn't clear, these are all that it could be.
pub fn find<'a>(
    evidence: &'a Evidence,
    around: &Surroundings,
    called: &str,
) -> Result<&'a Name, Vec<String>> {
    let called = match cfg!(windows) {
        true => called.replace('\\', "/"),
        false => called.into(),
    };
    let top = around.top.trim_end_matches('/');
    let undone = evidence.undone.iter().map(|it| &it.name);
    let names: BTreeSet<&Name> = evidence.files.keys().chain(undone).collect();
    let is_it = |name: &&Name| {
        let inside = called
            .strip_prefix(top)
            .and_then(|rest| rest.strip_prefix('/'));
        around.name(name) == called || ***name == *called || inside == Some(&**name)
    };
    if let Some(name) = names.iter().copied().find(is_it) {
        return Ok(name);
    }
    let end = format!("/{}", called.trim_start_matches("./"));
    let ends = names.into_iter();
    let ends = ends.filter(|name| format!("/{name}").ends_with(&end));
    let ends: Vec<&Name> = ends.collect();
    match ends[..] {
        [only] => Ok(only),
        _ => Err(ends.iter().map(|name| around.name(name)).collect()),
    }
}

/// One sentence for each thing that nobody knows.
fn gaps(all: &[Gap]) -> Vec<String> {
    let before = all.iter().filter_map(|gap| match gap {
        Gap::Before(name) => Some(&**name),
        _ => None,
    });
    let before: Vec<&str> = before.collect();
    let mut notes = Vec::new();
    if !before.is_empty() {
        let more = match before.len().saturating_sub(MOST_NAMES) {
            0 => String::new(),
            more => format!(" and {} more", number(more as u64)),
        };
        let shown = before.iter().take(MOST_NAMES).map(|name| code(name));
        let shown: Vec<String> = shown.collect();
        let shown = match more.is_empty() {
            true => and(&shown),
            false => shown.join(", "),
        };
        let they = if before.len() == 1 {
            "it has"
        } else {
            "they have"
        };
        notes.push(format!(
            "Nobody had looked at the files before {shown}{more} ran, so what {they} changed may be missing."
        ));
    }
    notes.extend(all.iter().filter_map(|gap| {
        Some(match gap {
            Gap::Before(_) | Gap::Unfinished(_) => return None,
            Gap::Clock => {
                "Somebody has set the clock back, so nobody knows what has changed since a check.".into()
            }
            Gap::Start => {
                "Nobody was watching when this turn began, so its first changes may be missing.".into()
            }
            Gap::End => {
                "Nobody could look at the files at the end, so the last changes may be missing.".into()
            }
            Gap::Restart => {
                "Sepulkit has ended in the middle of this, so what happened right before that may be missing."
                    .into()
            }
            Gap::Programs => {
                "The system hasn't told about all programs, so a check may be missing.".into()
            }
            Gap::Elsewhere(folder) => {
                format!("A command also worked in {}, and nobody has looked there.", code(folder))
            }
            Gap::Turns(count_) => {
                let turns = count(*count_, "turn", "turns");
                format!("In {turns}, nobody could look at the files, so what commands have changed there is missing.")
            }
            Gap::Unseen(1) => "One turn is missing here, because nobody has looked at what changed in it.".into(),
            Gap::Unseen(turns) => format!(
                "{} turns are missing here, because nobody has looked at what changed in them.",
                number(*turns)
            ),
            Gap::Other => "Only a newer version of Sepulkit can say what else isn't known.".into(),
        })
    }));
    notes
}

fn changed_file(name: String, pieces: &[Piece], is_own: bool) -> ChangedFile {
    let sum = Sum::of([pieces].into_iter(), is_own);
    let is_new = pieces.first().is_some_and(|piece| piece.before.is_none());
    let is_gone = pieces.last().is_some_and(|piece| piece.after.is_none());
    let mut notes: Vec<String> = Vec::new();
    for piece in pieces.iter().filter(|it| it.who != Who::Nobody) {
        let text = match (&piece.who, &piece.after) {
            (Who::Command(name), None) => format!("gone after {} ran", code(name)),
            (who, _) => by(who),
        };
        if !notes.contains(&text) {
            notes.push(text);
        }
    }
    let who = match &notes[..] {
        // How it began and how it ended says the most.
        [first, between @ .., last] if between.len() > 1 => {
            let steps = number(between.len() as u64);
            format!("{first}, then in {steps} more steps, then {last}")
        }
        _ => notes.join(", then "),
    };
    let note = match (is_new, is_gone, &*who) {
        (true, _, "edited") => "new".into(),
        (_, true, "edited") => "gone".into(),
        (_, _, "edited") => String::new(),
        (true, ..) => format!("new, {who}"),
        (_, true, _) if !who.contains("gone after") => format!("gone, {who}"),
        _ => who,
    };
    let counts = !pieces.is_empty() && sum.unknown == 0;
    let mut all = pieces.iter().flat_map(|it| &it.differences);
    let has_key = all.any(Difference::hides_key);
    let differences = seen(pieces).into_iter().map(|it| {
        let mut who: Vec<String> = Vec::new();
        for piece in &pieces[it.pieces.clone()] {
            let by = by(&piece.who);
            if who.last() != Some(&by) {
                who.push(by);
            }
        }
        let by = match it.pieces.len() {
            all if all == pieces.len() => String::new(),
            _ => upper(&who.join(", then ")),
        };
        let diff = it.difference.text.as_ref().map(ToString::to_string);
        changes::Difference {
            by,
            diff,
            content: None,
            can_undo: it.is_own(pieces) && !has_key,
        }
    });
    ChangedFile {
        name,
        added: (counts && !is_gone).then_some(sum.added),
        removed: (counts && !is_new).then_some(sum.removed),
        note,
        tone: Tone::Quiet,
        differences: differences.collect(),
        ..ChangedFile::default()
    }
}

fn by(who: &Who) -> String {
    match who {
        Who::Edit => "edited".into(),
        Who::Command(name) => format!("while {} ran", code(name)),
        Who::Git(name) => format!("from {}", code(name)),
        Who::Maybe(name) => format!("while {} ran, by that or by somebody else", code(name)),
        Who::Agent(name) => format!("by the agent in “{}”", in_one_line(name)),
        Who::Other => "by somebody else".into(),
        Who::OtherAfter(name) => {
            let name = code(name);
            format!("by somebody else after {name} ran, which may have changed it, too")
        }
        Who::Between => "by somebody after a turn".into(),
        Who::Undone => "by somebody who has taken something back".into(),
        Who::Nobody => "taken back later".into(),
        Who::Unknown => "nobody knows by whom".into(),
    }
}

impl Surroundings<'_> {
    /// From the folder of the session on. If it's outside of that, it's the whole path.
    pub fn name(&self, name: &str) -> String {
        let is_whole = name.starts_with('/') || name.get(1..3) == Some(":/");
        let name = in_one_line(name);
        if is_whole || self.folder.is_empty() {
            return name;
        }
        let inside = name.strip_prefix(self.folder);
        match inside.and_then(|rest| rest.strip_prefix('/')) {
            Some(rest) => rest.into(),
            None => format!("{}/{name}", self.top.trim_end_matches('/')),
        }
    }
}

impl Gap {
    /// Whether this turn may have changed something that's in no list because of that.
    fn hides_changes(&self) -> bool {
        matches!(
            self,
            Self::Before(_) | Self::Start | Self::End | Self::Turns(_) | Self::Unseen(_)
        )
    }
}

impl Evidence {
    /// What this turn has changed for certain.
    fn own(&self) -> Vec<(&Name, &Vec<Piece>)> {
        let is_own = |pieces: &&Vec<Piece>| pieces.iter().any(|piece| piece.who.is_own());
        self.files.iter().filter(|(_, it)| is_own(it)).collect()
    }

    /// What it may have changed, and nothing for certain.
    fn maybe_own(&self) -> impl Iterator<Item = &Name> {
        let is_it = |pieces: &Vec<Piece>| {
            let is_own = pieces.iter().any(|piece| piece.who.is_own());
            !is_own && pieces.iter().any(|piece| piece.who.is_maybe_own())
        };
        let files = self.files.iter().filter(move |(_, pieces)| is_it(pieces));
        files.map(|(name, _)| name)
    }

    /// The commands of Git that have brought something, and how many files each of them has changed.
    fn brought(&self) -> Vec<(&str, usize)> {
        let mut brought: Vec<(&str, usize)> = Vec::new();
        for pieces in self.files.values() {
            let mut names: Vec<&str> = pieces
                .iter()
                .filter_map(|piece| match &piece.who {
                    Who::Git(name) => Some(&**name),
                    _ => None,
                })
                .collect();
            names.dedup();
            for name in names {
                match brought.iter_mut().find(|(known, _)| *known == name) {
                    Some((_, count)) => *count += 1,
                    None => brought.push((name, 1)),
                }
            }
        }
        brought
    }
}

/// A check with its last run.
struct Latest<'a> {
    check: &'a Check,
    since: &'a Since,
    /// How many it took with the same files.
    tries: u64,
    /// How often it had failed before that, in the whole turn.
    failures: u64,
    /// It has failed, and nobody knows how the last run would have ended.
    is_open: bool,
    /// There's another run of it that hasn't ended yet.
    runs_again: bool,
}

/// Checks that haven't ended yet.
fn unfinished(evidence: &Evidence) -> Vec<&str> {
    let all = evidence.gaps.iter().filter_map(|gap| match gap {
        Gap::Unfinished(name) => Some(&**name),
        _ => None,
    });
    all.collect()
}

/// The newest first. What ran in another project says nothing about this one.
fn latest(evidence: &Evidence) -> Vec<Latest<'_>> {
    let mut latest: Vec<Latest> = Vec::new();
    let unfinished = unfinished(evidence);
    for Checked { check, since } in &evidence.checks {
        if check.place == Place::Elsewhere {
            continue;
        }
        let mut new = Latest {
            check,
            since,
            tries: 1,
            failures: 0,
            is_open: false,
            runs_again: unfinished.contains(&&*check.name),
        };
        let is_same = |it: &Latest| it.check.name == check.name && it.check.place == check.place;
        if let Some(at) = latest.iter().position(is_same) {
            let old = latest.remove(at);
            new.failures = old.failures + u64::from(old.has_failed());
            if old.has_failed() && old.nothing_has_changed() && new.nothing_has_changed() {
                new.tries = old.tries + 1;
            }
            new.is_open = check.code.is_none() && (old.has_failed() || old.is_open);
        }
        latest.push(new);
    }
    latest.reverse();
    latest
}

impl Latest<'_> {
    fn has_failed(&self) -> bool {
        self.check.code.is_some_and(|code| code != 0)
    }

    /// That's only true if somebody knows it.
    fn nothing_has_changed(&self) -> bool {
        self.since.as_ref().is_some_and(BTreeMap::is_empty)
    }

    fn called(&self) -> String {
        let name = code(&self.check.name);
        match &self.check.place {
            Place::In(folder) => format!("{name} in {}", code(folder)),
            _ => name,
        }
    }

    fn ended(&self) -> String {
        let check = self.check;
        match check.code {
            None if self.is_open && check.was_stopped => {
                "failed, and its last run was stopped".into()
            }
            None if self.is_open => "failed, and how its last run ended isn't known".into(),
            None if check.was_stopped => "was stopped".into(),
            None => "ran, but how it ended isn't known".into(),
            Some(0) if check.tests == Some(0) => "ran no test".into(),
            Some(0) if self.tries > 1 => format!("passed at the {} try", ordinal(self.tries)),
            Some(0) => "passed".into(),
            Some(_) => "failed".into(),
        }
    }

    fn shown(&self, names: &Names, is_blind: bool, around: &Surroundings) -> changes::Check {
        let check = self.check;
        let mut name = in_one_line(&check.name);
        if let Place::In(folder) = &check.place {
            name += &format!(" in {}", in_one_line(folder));
        }
        let tests = check.tests.filter(|tests| *tests > 0);
        let tests = tests.map(|tests| format!(" ({})", count(tests, "test", "tests")));
        let since = match self.since {
            None => "but nobody knows what has changed since".into(),
            Some(since) if !since.is_empty() => format!("but {}", names.changed(since, 1)),
            Some(_) if is_blind => "and no edit since then".into(),
            Some(_) => "with the files as they are now".into(),
        };
        let mut details = Vec::new();
        if let Some(since) = self.since.as_ref().filter(|since| since.len() > 1) {
            let shown = since.keys().take(MOST_SINCE);
            let shown: Vec<String> = shown.map(|name| code(names.short(name))).collect();
            let more = match since.len() - shown.len() {
                0 => String::new(),
                more => format!(" and {} more", number(more as u64)),
            };
            details.push(format!("Changed since: {}{more}", shown.join(", ")));
        }
        if self.failures > 0 {
            let times = count(self.failures, "time", "times");
            details.push(format!("It had failed {times} before."));
        }
        changes::Check {
            name,
            note: format!("{}{}, {since}", self.ended(), tests.unwrap_or_default()),
            tone: match self.nothing_has_changed() {
                _ if self.has_failed() || self.is_open => Tone::Failed,
                true if check.code.is_some() && check.tests != Some(0) => Tone::Quiet,
                _ => Tone::Warning,
            },
            took: i64::try_from(check.ended.since(check.begun).as_millis()).ok(),
            details,
            output: check.call.as_ref().and_then(|call| (around.output)(call)),
        }
    }
}

/// What only chooses some of the same tests: the program, its options for that, and whether that's also what the
/// words without an option do. Everything else may change what a check is about.
const CHOICES: &[(&str, &[&str], bool)] = &[
    ("cargo test", &[], true),
    ("cargo nextest run", &["-E"], true),
    ("vitest", &["-t"], true),
    ("vitest run", &["-t"], true),
    ("jest", &["-t"], true),
    ("npm test --", &["-t"], true),
    ("playwright test", &["-g", "--grep"], true),
    ("pytest", &["-k", "-m"], false),
    ("go test", &["-run"], false),
    ("dotnet test", &["--filter"], false),
];

/// Whether a check has surely covered everything that another one does: it has the same words, and only a choice of
/// tests is missing.
fn is_larger(one: &Check, other: &Check) -> bool {
    let starts = |name: &str, program: &str| format!("{name} ").starts_with(&format!("{program} "));
    let fits = |(program, ..): &&(&str, _, _)| starts(&other.name, program);
    let longest = CHOICES.iter().filter(fits).max_by_key(|it| it.0.len());
    let Some((program, options, has_names)) = longest.filter(|_| one.place == other.place) else {
        return false;
    };
    let alone = program.trim_end_matches(" --");
    if !starts(&one.name, alone) {
        return false;
    }
    let is_package =
        |word: &str| program.starts_with("cargo") && ["-p", "--package"].contains(&word);
    let mut all: Vec<&str> = one.name[alone.len()..].split_whitespace().collect();
    let workspace = all.iter().position(|word| *word == "--workspace");
    let has_all = program.starts_with("cargo") && workspace.is_some();
    if let Some(at) = workspace.filter(|_| has_all) {
        all.remove(at);
    }
    let mut words = other.name[program.len()..].split_whitespace();
    let mut left = Vec::new();
    while let Some(word) = words.next() {
        if options.contains(&word) {
            words.next();
        } else if is_package(word) {
            let package = words.next();
            if !has_all {
                left.extend([word].into_iter().chain(package));
            }
        } else if !has_names || word.starts_with('-') {
            left.push(word);
        }
    }
    all == left
}

/// How many lines are new and gone.
#[derive(Default)]
struct Sum {
    added: u64,
    removed: u64,
    /// How many files could be counted, and how many couldn't.
    known: u64,
    unknown: u64,
}

impl Sum {
    fn of<'a>(files: impl Iterator<Item = &'a [Piece]>, only_own: bool) -> Self {
        let mut sum = Self::default();
        for pieces in files {
            let counted = || pieces.iter().filter(|it| !only_own || it.who.is_own());
            if counted().any(|piece| piece.differences.is_empty()) {
                sum.unknown += 1;
                continue;
            }
            sum.known += 1;
            let steps = steps(pieces).into_iter();
            for it in steps.filter(|it| !only_own || it.is_own(pieces)) {
                sum.added += it.difference.added;
                sum.removed += it.difference.removed;
            }
        }
        sum
    }

    /// Empty if nothing of it can be counted.
    fn shown(&self) -> String {
        let of_them = match self.unknown {
            _ if self.known == 0 => return String::new(),
            0 => String::new(),
            _ => format!(" in {} of them", number(self.known)),
        };
        let (added, removed) = (number(self.added), number(self.removed));
        format!(" +{added} −{removed}{of_them}")
    }
}

/// How files are called in sentences: without their folders, unless another one has the same name.
struct Names<'a>(BTreeSet<&'a str>);

impl<'a> Names<'a> {
    fn of(evidence: &'a Evidence) -> Self {
        let since = evidence.checks.iter().filter_map(|it| it.since.as_ref());
        let since = since.flat_map(BTreeMap::keys);
        let failed = evidence.failed.iter().map(|it| &it.name);
        let undone = evidence.undone.iter().map(|it| &it.name);
        let all = evidence.files.keys().chain(since).chain(failed);
        Self(all.chain(undone).map(|name| &**name).collect())
    }

    fn short<'b>(&self, name: &'b str) -> &'b str {
        let mut start = name.trim_end_matches('/').len();
        loop {
            start = name[..start].rfind('/').unwrap_or(0);
            let short = name[start..].trim_start_matches('/');
            let is_it = |other: &&str| {
                let rest = other.strip_suffix(short).filter(|_| *other != name);
                rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            };
            if start == 0 || !self.0.iter().any(is_it) {
                return short;
            }
        }
    }

    fn list(&self, names: &[&str], most: usize) -> String {
        let shown = names.iter().take(most);
        let shown: Vec<String> = shown.map(|name| code(self.short(name))).collect();
        match names.len() - shown.len() {
            0 => and(&shown),
            more => format!("{} and {} more", shown.join(", "), number(more as u64)),
        }
    }

    /// Such as "`a.rs` has changed since".
    fn changed(&self, since: &BTreeMap<Name, bool>, most: usize) -> String {
        let all: Vec<&str> = since.keys().map(|name| &**name).collect();
        if let [only] = all[..]
            && let Some(folder) = only.strip_suffix('/')
        {
            let place = match folder {
                "" => String::new(),
                folder => format!("in {} ", code(folder)),
            };
            return format!("something may have come and gone {place}since");
        }
        let names = match all.len() {
            many if many > most => files(many),
            _ => self.list(&all, most),
        };
        let has = if all.len() == 1 { "has" } else { "have" };
        match since.values().any(|is_certain| *is_certain) {
            true => format!("{names} {has} changed since"),
            false => format!("{names} may have changed since"),
        }
    }
}

/// People see what's between two of these as a name, so there can't be any in it.
pub fn code(name: &str) -> String {
    format!("`{}`", in_one_line(name))
}

fn in_one_line(text: &str) -> String {
    text.replace('`', "'").replace(char::is_control, " ")
}

fn and(all: &[String]) -> String {
    match all {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn count(count: u64, one: &str, many: &str) -> String {
    format!("{} {}", number(count), if count == 1 { one } else { many })
}

fn files(count_: usize) -> String {
    count(count_ as u64, "file", "files")
}

/// With a comma between the thousands.
fn number(number: u64) -> String {
    let digits = number.to_string();
    let mut shown = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            shown.push(',');
        }
        shown.push(digit);
    }
    shown
}

fn ordinal(number: u64) -> String {
    let end = match (number % 10, number % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{number}{end}")
}

fn upper(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(chars).collect()
}
