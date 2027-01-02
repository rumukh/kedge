//! Who has changed what, and what has changed since a check.
//!
//! There's no disk, no clock and no window in here. Everything follows from what's given.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
};

use sepulkit_core::{id::PromptId, time::Timestamp};
use sepulkit_saved::are_named_in;
use sepulkit_tools::{Hidden, INSTEAD, checks::About};
use serde::{Deserialize, Serialize};

use crate::{
    back::without_sections,
    look::{BLUR, Commit, Look, Looks, Name},
    net::steps,
    state::{File, Hash, State, is_same},
    undo::out,
};

/// If a file has changed later than this after the look before, and nothing of the agent ran in between, it's likely
/// enough that it was somebody else. In milliseconds.
const LONGEST_GAP: u64 = 60_000;

/// Nobody else is so quick that they copy what a command has made within this time after it. In milliseconds.
const QUICKEST: u64 = 1_000;

/// An edit, with what it has found and left behind. Of this agent, or of another one on the same host.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Edit {
    pub name: Name,
    pub begun: Timestamp,
    pub ended: Timestamp,
    /// Otherwise, it has changed nothing.
    pub has_worked: bool,
    pub before: State,
    pub after: State,
    /// When somebody had changed the file the last time before that, and when it was made.
    pub found_at: Option<Timestamp>,
    pub found_born: Option<Timestamp>,
    /// What's different, for a file that nobody else knows.
    pub difference: Option<Difference>,
    /// The name of the other agent's session. If it isn't from this agent and there's none, somebody has taken back what
    /// an agent had done.
    pub by: Option<Box<str>>,
}

/// What's different in a text.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    pub added: u64,
    pub removed: u64,
    /// In the usual form, with a line that starts with `@@` before each place. `None` if it's too large.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Box<str>>,
}

impl Difference {
    /// One of the lines can have a key of the user, and all of this is saved and shown. Nobody should see what's `hidden`.
    pub fn hide(&mut self, hidden: &Hidden) {
        if let Some(text) = &mut self.text
            && let Cow::Owned(without) = hidden.hide(text)
        {
            *text = without.into();
        }
    }

    /// Something in there only stands for a key. So it doesn't say what was in the file.
    pub fn hides_key(&self) -> bool {
        let text = self.text.as_deref();
        text.is_some_and(|text| text.contains(INSTEAD))
    }
}

/// Anything else that can change files.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Command {
    /// What to call it: what changes something in there.
    pub name: Box<str>,
    /// All of it.
    pub text: Box<str>,
    pub begun: Timestamp,
    /// `None` if it still runs.
    pub ended: Option<Timestamp>,
    /// It's only Git, and gets files from a commit, a stash or a patch.
    pub brings: bool,
    /// Apart from what its checks leave behind, it doesn't change anything.
    pub changes_nothing: bool,
    /// Its call has returned before its end.
    pub goes_on: bool,
    pub checks: Vec<Check>,
    /// Checks that are in its text. As long as it runs, nobody knows more about them.
    pub unfinished: Vec<Box<str>>,
    /// The system hasn't told about all programs in there.
    pub has_gaps: bool,
    /// The folder that it has worked in at last, if that's outside of the project.
    pub elsewhere: Option<Box<str>>,
    /// To find it again.
    pub call: Option<Box<str>>,
    /// The name of another agent's session.
    pub by: Option<Box<str>>,
}

/// A test, a lint or a build.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub name: Box<str>,
    #[serde(default)]
    pub is_test: bool,
    #[serde(default, skip_serializing_if = "Place::is_here")]
    pub place: Place,
    pub begun: Timestamp,
    pub ended: Timestamp,
    /// `None` if nobody knows, or if it was stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub was_stopped: bool,
    /// How many tests have run, if it says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tests: Option<u64>,
    /// The call that it was in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Box<str>>,
}

/// Where a check has run.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// In the folder of the session.
    #[default]
    Here,
    /// In another folder of the same project.
    In(Box<str>),
    /// In another project. So it says nothing about this one.
    Elsewhere,
}

impl Place {
    fn is_here(&self) -> bool {
        *self == Self::Here
    }
}

/// Everything that somebody has seen or written down.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    /// Somebody has set the clock back, so the times of files say nothing. All others are still in order.
    pub clock_was_set_back: bool,
    /// See [`Begun::copies_keep_time`](crate::log::Begun::copies_keep_time).
    pub copies_keep_time: bool,
    /// From when until when Sepulkit wasn't there after a crash. What it knew right before that may be missing, too.
    pub absences: Vec<(Timestamp, Timestamp)>,
    /// Empty if nobody could look.
    pub looks: Vec<Look>,
    /// Why that is.
    pub blind: Blind,
    pub edits: Vec<Edit>,
    pub commands: Vec<Command>,
    /// What others have done at the same time.
    pub other_edits: Vec<Edit>,
    pub other_commands: Vec<Command>,
    /// What has happened before this isn't a part of the turn. It's only later than the first look if that's an old
    /// one.
    pub begun: Timestamp,
    /// What was different in the first look from the last one of the turn before.
    pub between: Before,
    /// What of all this was taken back, or put back again. Each of these is also an edit.
    pub undone: Vec<Undone>,
}

/// What follows from that.
///
/// It's saved with the turn, so it may only grow.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Evidence {
    /// What has happened to each file, one after the other. Files that are the same again aren't in here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<Name, Vec<Piece>>,
    /// In the order in which they have run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Checked>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<Failed>,
    /// Nobody could look, so only the edits are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blind: Option<Blind>,
    /// What else nobody knows, if it matters here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<Gap>,
    /// What has changed since the turn before this one. That's only for [`together`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub between: Before,
    /// The last commit when the turn began. It has what was in all files that weren't different from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Commit,
    /// What was in files when the turn began, if nobody could find that anywhere else.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub texts: BTreeMap<Hash, Box<str>>,
    /// What somebody has taken back of it, or put back again, one after the other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undone: Vec<Undone>,
}

/// Somebody has taken back what the agent had done in a file, or has put it back again.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Undone {
    /// With this ID, the safety net has the file as it was before that.
    pub id: Box<str>,
    pub name: Name,
    pub at: Timestamp,
    /// Which parts of what people see as different. Empty if it's the whole file, and nobody can compare it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub spots: Vec<Spot>,
    /// It has put back what this one had taken back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub puts_back: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: State,
    /// What's different then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difference: Option<Difference>,
    /// The newest turn at that time. If it was still running, what it says about this file has this already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<PromptId>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub was_running: bool,
    /// It happened before the turn that it's about was over, or before that one went on. So what the turn says about the
    /// file has it already, and its parts don't say anything any more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_within: bool,
    /// The agent has done it itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub by_agent: bool,
}

impl Undone {
    /// The agent has tried something in its turn and has taken it back. So nobody else has to hear of it.
    pub fn is_detour(&self) -> bool {
        self.is_within && self.by_agent
    }
}

/// A part of one of the differences that people see of a file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Spot {
    /// The first one is 0.
    pub difference: usize,
    /// The line that starts with `@@`.
    pub head: Box<str>,
}

/// What has changed between a turn and the one before. `None` if nobody knows.
pub type Before = Option<BTreeMap<Name, Piece>>;

/// Why nobody could look at a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blind {
    /// It's the folder of a chat, without a repository. Nobody expects a check there, or misses other changes.
    Chat,
    /// It's on another computer, or in the Linux on this one.
    FarAway,
    /// Its repository has settings that could start a program.
    Settings,
    /// There's no Git on this computer, or it has failed.
    Failed,
    /// There's no repository.
    // Also stands for anything that a newer version may add, so it has to come last.
    #[default]
    #[serde(other)]
    NoRepository,
}

/// Something that nobody knows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "gap",
    content = "about",
    rename_all = "snake_case",
    from = "saved::Gap"
)]
pub enum Gap {
    /// What this command has changed, because nobody had looked before it ran.
    Before(Box<str>),
    /// What has happened after what.
    Clock,
    /// What has changed in the first part of the turn, because nobody was watching yet.
    Start,
    /// What the last commands have changed, because nobody could look after them.
    End,
    /// What has happened right before Sepulkit had ended in the middle of it.
    Restart,
    /// Whether there were other checks, because the system hasn't told about all programs.
    Programs,
    /// How this check ends, because its command still runs.
    Unfinished(Box<str>),
    /// What a command has changed in this folder, which isn't in the project.
    Elsewhere(Box<str>),
    /// What commands have changed in so many turns, because nobody could look.
    Turns(u64),
    /// What has changed in so many turns, because an earlier version or another program was at work.
    Unseen(u64),
    /// Only a newer version knows what.
    Other,
}

/// A part of what has happened to a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Piece {
    #[serde(flatten)]
    pub who: Who,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
    /// What's different. If several edits are put together, each can have one of its own. It's empty if there's no text
    /// to compare.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<Difference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "who",
    content = "name",
    rename_all = "snake_case",
    from = "saved::Who"
)]
pub enum Who {
    /// An edit of this agent. That's certain.
    Edit,
    /// It has happened while this command ran.
    Command(Box<str>),
    /// The same with a command of Git that brings something.
    Git(Box<str>),
    /// It was this command or somebody else.
    Maybe(Box<str>),
    /// An edit of the agent in another session. That's certain.
    Agent(Box<str>),
    /// Nothing of this agent ran at that time.
    Other,
    /// The same, but this command had run before that, and may have changed the file, too.
    OtherAfter(Box<str>),
    /// It has happened after one turn and before the next one.
    Between,
    /// Somebody has taken back what an agent had done, or has put it back again.
    Undone,
    /// What was done here was taken back later, or this is where that has happened. Only for [`together`], if it can't be
    /// left out.
    Nobody,
    /// Nobody knows, or only a newer version does.
    Unknown,
}

/// How some of it is read, whatever a newer version has added there.
mod saved {
    use serde::Deserialize;
    use serde_json::Value;

    #[derive(Deserialize)]
    pub struct Who {
        who: Kind,
        #[serde(default)]
        name: Value,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Kind {
        Edit,
        Command,
        Git,
        Maybe,
        Agent,
        Other,
        OtherAfter,
        Between,
        Undone,
        Nobody,
        #[serde(other)]
        Unknown,
    }

    impl From<Who> for super::Who {
        fn from(Who { who, name }: Who) -> Self {
            let name = name.as_str().unwrap_or_default().into();
            match who {
                Kind::Edit => Self::Edit,
                Kind::Command => Self::Command(name),
                Kind::Git => Self::Git(name),
                Kind::Maybe => Self::Maybe(name),
                Kind::Agent => Self::Agent(name),
                Kind::Other => Self::Other,
                Kind::OtherAfter => Self::OtherAfter(name),
                Kind::Between => Self::Between,
                Kind::Undone => Self::Undone,
                Kind::Nobody => Self::Nobody,
                Kind::Unknown => Self::Unknown,
            }
        }
    }

    #[derive(Deserialize)]
    pub struct Gap {
        gap: Missing,
        #[serde(default)]
        about: Value,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Missing {
        Before,
        Clock,
        Start,
        End,
        Restart,
        Programs,
        Unfinished,
        Elsewhere,
        Turns,
        Unseen,
        #[serde(other)]
        Other,
    }

    impl From<Gap> for super::Gap {
        fn from(Gap { gap, about }: Gap) -> Self {
            let name = || about.as_str().unwrap_or_default().into();
            match gap {
                Missing::Before => Self::Before(name()),
                Missing::Clock => Self::Clock,
                Missing::Start => Self::Start,
                Missing::End => Self::End,
                Missing::Restart => Self::Restart,
                Missing::Programs => Self::Programs,
                Missing::Unfinished => Self::Unfinished(name()),
                Missing::Elsewhere => Self::Elsewhere(name()),
                Missing::Turns => Self::Turns(about.as_u64().unwrap_or_default()),
                Missing::Unseen => Self::Unseen(about.as_u64().unwrap_or_default()),
                Missing::Other => Self::Other,
            }
        }
    }
}

impl Who {
    /// Whether it counts as a change of this turn.
    pub fn is_own(&self) -> bool {
        matches!(self, Self::Edit | Self::Command(_))
    }

    /// Whether it may be one.
    pub fn is_maybe_own(&self) -> bool {
        matches!(self, Self::Maybe(_) | Self::OtherAfter(_) | Self::Unknown)
    }
}

/// What has changed since a check began, and whether that's certain. A name with `/` at its end is a folder in which
/// something may have come and gone. `None` if nobody knows.
pub type Since = Option<BTreeMap<Name, bool>>;

/// How a check has gone, and what it still says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Checked {
    #[serde(flatten)]
    pub check: Check,
    pub since: Since,
}

/// An edit that hasn't worked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub name: Name,
    /// This turn has changed the file after that. Maybe that has made up for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub was_changed_later: bool,
}

impl Command {
    /// What the text of a command for the shell says about it.
    pub fn of_shell(text: &str) -> Self {
        let about = About::new(text);
        Self {
            unfinished: about.names().map(Into::into).collect(),
            name: about.name.into(),
            text: text.into(),
            brings: about.brings,
            changes_nothing: about.changes_nothing,
            ..Self::default()
        }
    }

    /// Whether it ran when a file has got this time. That one is never ahead of the clock.
    fn ran_at(&self, at: Timestamp) -> bool {
        self.begun.0 <= at.0 + BLUR && self.ended.is_none_or(|ended| at <= ended)
    }

    fn ended_after(&self, at: Timestamp) -> bool {
        self.ended.is_none_or(|ended| ended > at)
    }

    /// As far as its text says it.
    fn copies(&self) -> bool {
        let text = self.text.to_lowercase();
        let mut words = text.split(|it: char| !it.is_alphanumeric());
        words.any(|it| it.starts_with("copy") || ["cp", "cpi", "robocopy", "xcopy"].contains(&it))
    }
}

impl Edit {
    /// When the file has become what this edit has found, see [`Change::since`].
    fn found_since(&self, is_new: bool) -> Option<Timestamp> {
        self.found_at.max(self.found_born.filter(|_| is_new))
    }

    fn has_changed(&self) -> bool {
        self.has_worked && !is_same(&self.before, &self.after)
    }
}

/// Finds out what has happened in a turn.
pub fn evidence(seen: &Seen) -> Evidence {
    let changed = seen.looks.iter().flat_map(|look| look.changes.keys());
    let edited = seen.edits.iter().filter(|edit| edit.has_worked);
    let names: BTreeSet<&Name> = changed.chain(edited.map(|edit| &edit.name)).collect();
    // With an old look, everything that's from before this turn has an earlier time.
    let is_old = seen.looks.first().is_some_and(|look| look.is_old);
    let between = seen.between.clone();
    let mut between = between.or_else(|| is_old.then(BTreeMap::new));
    let mut single: BTreeMap<&Name, Vec<Piece>> = BTreeMap::new();
    let originals = &Originals::of(seen);
    for name in names {
        let (before, pieces) = seen.pieces(name, originals);
        if let (Some(last), Some(between)) = (before, &mut between) {
            match between.get_mut(name) {
                Some(known) => (known.after, known.at) = (last.after, last.at),
                None => drop(between.insert(name.clone(), last)),
            }
        }
        single.insert(name, pieces);
    }
    let was_changed_later = |failed: &Edit| {
        let is_later = |piece: &Piece| piece.at.is_some_and(|at| at >= failed.ended);
        let mut pieces = single.get(&failed.name).into_iter().flatten();
        pieces.any(|piece| piece.who.is_own() && is_later(piece))
    };
    let failed = seen.edits.iter().filter(|edit| !edit.has_worked);
    let failed = failed.map(|edit| Failed {
        name: edit.name.clone(),
        was_changed_later: was_changed_later(edit),
    });
    let failed = failed.collect();
    let runs = seen.commands.iter();
    let runs = runs.flat_map(|command| command.checks.iter().map(move |check| (command, check)));
    let mut runs: Vec<(&Command, &Check)> = runs.collect();
    // They also get their times from the computer.
    if !seen.clock_was_set_back {
        runs.sort_by_key(|(_, check)| check.begun);
    }
    let mut known = BTreeSet::new();
    let checks = runs.into_iter().rev().map(|(command, check)| {
        let mut since = seen.since(command, check, originals);
        if !known.insert((&check.name, &check.place)) {
            shorten(&mut since);
        }
        Checked {
            since,
            check: check.clone(),
        }
    });
    let mut checks: Vec<Checked> = checks.collect();
    checks.reverse();
    // If the first look came too late, nobody can see what they've done.
    let first = seen.looks.first().filter(|look| !look.is_old);
    let is_before = |it: &&Command| {
        let is_over = |first: &Look| it.ended.is_some_and(|ended| ended <= first.begun);
        first.is_some_and(is_over) && !it.changes_nothing
    };
    let before = seen.commands.iter().filter(is_before);
    let mut gaps: Vec<Gap> = before.map(|it| Gap::Before(it.name.clone())).collect();
    gaps.dedup();
    gaps.extend(seen.clock_was_set_back.then_some(Gap::Clock));
    let has_gaps = seen.commands.iter().any(|it| it.has_gaps);
    gaps.extend(has_gaps.then_some(Gap::Programs));
    let running = seen.commands.iter().filter(|it| it.ended.is_none());
    let unfinished: BTreeSet<&Box<str>> = running.flat_map(|it| &it.unfinished).collect();
    gaps.extend(unfinished.into_iter().cloned().map(Gap::Unfinished));
    let elsewhere = seen.commands.iter().filter_map(|it| it.elsewhere.clone());
    let elsewhere: BTreeSet<Box<str>> = elsewhere.collect();
    gaps.extend(elsewhere.into_iter().map(Gap::Elsewhere));
    let files = single.into_iter().filter_map(|(name, pieces)| {
        let pieces = joined(pieces);
        let (first, last) = (pieces.first()?, pieces.last()?);
        let is_other = !is_same(&first.before, &last.after);
        is_other.then(|| (name.clone(), pieces))
    });
    Evidence {
        files: files.collect(),
        checks,
        failed,
        blind: seen.looks.is_empty().then_some(seen.blind),
        gaps,
        between,
        commit: seen.looks.first().and_then(|look| look.commit.clone()),
        undone: seen.undone.clone(),
        ..Evidence::default()
    }
}

/// People only see what has changed since the last run of a check. Of all others, it only matters whether there was
/// something. Otherwise, a long turn would have all of its files many times.
fn shorten(since: &mut Since) {
    if let Some(since) = since {
        let first = since.pop_first();
        *since = first.into_iter().collect();
    }
}

/// A turn, for [`together`].
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Its ID, and then those of the turns after it in which nothing has happened to files.
    pub turns: Vec<PromptId>,
    pub evidence: Evidence,
}

/// The same for several turns, one after the other.
pub fn together(turns: Vec<Known>) -> Evidence {
    let late = turns.iter().flat_map(|it| &it.evidence.undone);
    let late = late.filter(|it| !it.is_within).map(|it| it.name.clone());
    let late: BTreeSet<Name> = late.collect();
    let left = (!late.is_empty()).then(|| without_undone(&turns, &late));
    let mut all = one_after_the_other(turns, true);
    // If somebody else was at a file in between, nobody can say what its differences come to. Then those that were taken
    // back would count twice.
    let is_shared = |name: &&Name| {
        (all.files.get(*name)).is_some_and(|it| it.iter().any(|it| !it.who.is_own()))
    };
    let shared: Vec<&Name> = late.iter().filter(is_shared).collect();
    if let Some(left) = left.filter(|_| !shared.is_empty()) {
        let mut left = one_after_the_other(left, false).files;
        for name in shared {
            match left.remove(name) {
                Some(pieces) => drop(all.files.insert(name.clone(), pieces)),
                None => drop(all.files.remove(name)),
            }
        }
    }
    all
}

/// The same turns, but their differences don't have any more what was taken back after them. This is only about these
/// files.
fn without_undone(turns: &[Known], names: &BTreeSet<Name>) -> Vec<Known> {
    // What was taken back of the turns until then.
    let mut late: Vec<&Undone> = Vec::new();
    let left = turns.iter().map(|turn| {
        let evidence = &turn.evidence;
        let mut files: BTreeMap<Name, Vec<Piece>> = BTreeMap::new();
        for name in names {
            let Some(pieces) = evidence.files.get(name) else {
                continue;
            };
            let mut pieces = left_of(pieces, out(evidence, name).as_ref());
            // If that was while this one ran, it's among its pieces.
            let is_undone = |it: &Difference| {
                let mut late = late.iter().filter(|undone| undone.name == *name);
                late.any(|undone| undone.difference.as_ref() == Some(it))
            };
            for piece in &mut pieces {
                let before = piece.differences.len();
                piece.differences.retain(|it| !is_undone(it));
                if piece.differences.is_empty() && before > 0 {
                    piece.who = Who::Nobody;
                }
            }
            files.insert(name.clone(), pieces);
        }
        let undone = evidence.undone.iter().filter(|it| names.contains(&it.name));
        let (within, after): (Vec<&Undone>, Vec<&Undone>) = undone.partition(|it| it.is_within);
        // The turn itself doesn't have that, so it's something new if somebody has put it back later.
        let is_new = |it: &&Undone| {
            let mut within = within.iter();
            within.any(|within| it.puts_back.as_ref() == Some(&within.id))
        };
        late.extend(after.iter().copied().filter(|it| !is_new(it)));
        let undone = after.into_iter().map(|it| Undone {
            difference: it.difference.clone().filter(|_| is_new(&it)),
            ..it.clone()
        });
        let between = evidence.between.as_ref().map(|all| {
            let all = all.iter().filter(|(name, _)| names.contains(*name));
            all.map(|(name, it)| (name.clone(), it.clone())).collect()
        });
        Known {
            turns: turn.turns.clone(),
            evidence: Evidence {
                files,
                between,
                blind: evidence.blind,
                undone: undone.collect(),
                ..Evidence::default()
            },
        }
    });
    left.collect()
}

/// What has happened to a file, without these parts of what the agent has done. `None` stands for all of them.
fn left_of(pieces: &[Piece], out: Option<&BTreeSet<&Spot>>) -> Vec<Piece> {
    let (mut left, mut at, mut shown) = (Vec::new(), 0, 0);
    let steps = steps(pieces);
    let mut steps = steps.iter().peekable();
    while let Some(first) = pieces.get(at) {
        let (mut end, mut differences) = (at + 1, Vec::new());
        while let Some(step) = steps.next_if(|it| it.pieces.start == at) {
            end = step.pieces.end;
            let text = step.difference.text.as_deref();
            let here = out
                .into_iter()
                .flatten()
                .filter(|it| text.is_some() && it.difference == shown);
            let heads: BTreeSet<&str> = here.map(|it| &*it.head).collect();
            shown += usize::from(text.is_some());
            let rest = match text {
                _ if out.is_none() => None,
                Some(text) if !heads.is_empty() => {
                    let rest = without_sections(text, &heads);
                    rest.map(|(text, [added, removed])| Difference {
                        added,
                        removed,
                        text: Some(text.into()),
                    })
                }
                _ => Some(step.difference.clone().into_owned()),
            };
            differences.extend(rest);
        }
        let has_parts = first.who.is_own() && !(out.is_some() && first.differences.is_empty());
        let is_gone = differences.is_empty();
        for (index, piece) in pieces[at..end].iter().enumerate() {
            left.push(match has_parts {
                true if is_gone => Piece {
                    who: Who::Nobody,
                    differences: Vec::new(),
                    ..piece.clone()
                },
                // For people, all of these are one difference.
                true if index > 0 => Piece {
                    differences: vec![Difference {
                        text: Some("".into()),
                        ..Difference::default()
                    }],
                    ..piece.clone()
                },
                true => Piece {
                    differences: std::mem::take(&mut differences),
                    ..piece.clone()
                },
                false => piece.clone(),
            });
        }
        at = end;
    }
    left
}

/// Everything that has happened in these turns and between them. `counts_undone`: what was taken back belongs to the
/// agent's work, as if it had done less. Otherwise, that's only so if it has a difference.
fn one_after_the_other(turns: Vec<Known>, counts_undone: bool) -> Evidence {
    // What somebody has taken back after each of them. If that was during another one, that one has seen it.
    let mut undone: Vec<BTreeMap<Name, Vec<Undone>>> = vec![BTreeMap::new(); turns.len()];
    let mut during: Vec<Undone> = Vec::new();
    let each = turns.iter().flat_map(|it| &it.evidence.undone);
    let mut each: Vec<&Undone> = each.filter(|it| !it.is_within).collect();
    each.sort_by_key(|it| it.at);
    for it in each {
        let after = it.since.filter(|_| !it.was_running);
        let after = after.and_then(|id| turns.iter().position(|it| it.turns.contains(&id)));
        match after {
            Some(at) => undone[at]
                .entry(it.name.clone())
                .or_default()
                .push(it.clone()),
            None => during.push(it.clone()),
        }
    }
    let mut turns: Vec<Evidence> = turns.into_iter().map(|it| it.evidence).collect();
    for piece in turns.iter_mut().flat_map(|it| &mut it.files) {
        let (name, pieces) = piece;
        let here = during.iter().filter(|it| it.name == *name);
        let here = here.filter(|it| counts_undone || it.difference.is_some());
        let here: Vec<&Undone> = here.collect();
        for piece in pieces.iter_mut().filter(|it| it.who == Who::Undone) {
            if leads_through(piece, &here) {
                piece.who = Who::Edit;
            }
        }
    }
    let with_undone = |between, undone| with_undone(between, undone, counts_undone);

    let blind = turns.iter().filter(|turn| turn.blind.is_some()).count();
    let mut all = Evidence {
        blind: match blind == turns.len() {
            true => turns.last().and_then(|turn| turn.blind),
            false => None,
        },
        files: with_undone(None, undone.pop().unwrap_or_default()),
        ..Evidence::default()
    };
    let first = turns.len().saturating_sub(1);
    let mut knows_all = true;
    for (at, turn) in turns.into_iter().rev().enumerate() {
        // By now, `all` has everything that has happened after this turn.
        let later = all.files.iter().filter_map(|(name, pieces)| {
            let (first, last) = (pieces.first()?, pieces.last()?);
            let is_other = !is_same(&first.before, &last.after);
            is_other.then(|| (name.clone(), last.after.is_some()))
        });
        let later: BTreeMap<Name, bool> = later.collect();
        let mut checks = turn.checks;
        for Checked { check, since } in &mut checks {
            let Some(known) = since else { continue };
            let is_same =
                |it: &Checked| (&it.check.name, &it.check.place) == (&check.name, &check.place);
            let most = match all.checks.iter().any(is_same) {
                true => 1,
                false => usize::MAX,
            };
            known.extend(
                later
                    .iter()
                    .take(most)
                    .map(|(name, it)| (name.clone(), *it)),
            );
            if known.is_empty() && !knows_all {
                *since = None;
            }
            if most == 1 {
                shorten(since);
            }
        }
        checks.append(&mut all.checks);
        all.checks = checks;
        let was_repaired = |failed: &Failed| {
            let mut pieces = all.files.get(&failed.name).into_iter().flatten();
            failed.was_changed_later || pieces.any(|piece| piece.who.is_own())
        };
        let mut failed = turn.failed;
        failed.retain(|failed| !was_repaired(failed));
        failed.append(&mut all.failed);
        all.failed = failed;
        put_before(&mut all.files, turn.files);
        let mut gaps = turn.gaps;
        // What still runs is in the last one, too.
        gaps.retain(|gap| at == 0 || !matches!(gap, Gap::Unfinished(_)));
        gaps.append(&mut all.gaps);
        all.gaps = gaps;
        // What was there before all of them doesn't matter.
        if at < first {
            knows_all &= turn.between.is_some();
            let undone = undone.pop().unwrap_or_default();
            put_before(&mut all.files, with_undone(turn.between, undone));
        }
    }
    all.files = std::mem::take(&mut all.files)
        .into_iter()
        .filter(|(_, pieces)| {
            let is_other = |piece: &Piece| !matches!(piece.who, Who::Between | Who::Nobody);
            pieces.iter().any(is_other)
        })
        .map(|(name, pieces)| (name, joined(pieces)))
        .filter(|(_, pieces)| match (pieces.first(), pieces.last()) {
            (Some(first), Some(last)) => !is_same(&first.before, &last.after),
            _ => false,
        })
        .collect();
    let mut gaps: Vec<Gap> = Vec::new();
    for gap in all.gaps {
        if !gaps.contains(&gap) {
            gaps.push(gap);
        }
    }
    gaps.extend((all.blind.is_none() && blind > 0).then_some(Gap::Turns(blind as u64)));
    all.gaps = gaps;
    all
}

/// Adds what has happened to these files before that.
fn put_before(files: &mut BTreeMap<Name, Vec<Piece>>, earlier: BTreeMap<Name, Vec<Piece>>) {
    for (name, mut pieces) in earlier {
        let later = files.entry(name).or_default();
        let ends = pieces.last().map(|last| last.after.clone());
        if let (Some(before), Some(next)) = (ends, later.first()) {
            pieces.extend(unseen(&before, &next.before));
        }
        pieces.append(later);
        *later = pieces;
    }
}

/// What nobody has seen between these two, if there's anything.
fn unseen(before: &State, after: &State) -> Option<Piece> {
    (!is_same(before, after)).then(|| Piece {
        who: Who::Between,
        before: before.clone(),
        after: after.clone(),
        at: None,
        differences: Vec::new(),
    })
}

/// What has happened between two turns, or after the last one.
fn with_undone(
    between: Before,
    undone: BTreeMap<Name, Vec<Undone>>,
    counts_undone: bool,
) -> BTreeMap<Name, Vec<Piece>> {
    let knows_all = between.is_some();
    let mut between = between.unwrap_or_default();
    let mut all: BTreeMap<Name, Vec<Piece>> = BTreeMap::new();
    for (name, mut undone) in undone {
        let known = between.remove(&name);
        // If nobody had looked before the next turn did something, it's in there, together with that.
        if let Some(last) = &known {
            let mut all = undone.iter();
            let unseen = all.position(|it| is_same(&it.before, &last.after));
            undone.truncate(unseen.unwrap_or(undone.len()));
        } else if knows_all {
            continue;
        }
        let mut now = match &known {
            Some(piece) => piece.before.clone(),
            None => undone[0].before.clone(),
        };
        let pieces = all.entry(name).or_default();
        for it in undone {
            pieces.extend(unseen(&now, &it.before));
            now.clone_from(&it.after);
            pieces.push(Piece {
                who: match counts_undone || it.difference.is_some() {
                    true => Who::Edit,
                    false => Who::Nobody,
                },
                before: it.before,
                after: it.after,
                at: Some(it.at),
                differences: it.difference.into_iter().collect(),
            });
        }
        pieces.extend(known.and_then(|piece| unseen(&now, &piece.after)));
    }
    let others = between.into_iter().map(|(name, piece)| (name, vec![piece]));
    all.extend(others);
    all
}

/// Whether these, one after the other, are what has happened there.
fn leads_through(piece: &Piece, undone: &[&Undone]) -> bool {
    let mut now = &piece.before;
    for it in undone {
        if is_same(now, &it.before) {
            now = &it.after;
        }
    }
    is_same(now, &piece.after)
}

impl Seen {
    /// All that has happened to a file, one after the other. Edits are certain. Everything else is seen by looking. Also
    /// says what somebody had changed just before this turn.
    fn pieces(&self, name: &str, originals: &Originals) -> (Option<Piece>, Vec<Piece>) {
        let looks = Looks(&self.looks);
        let edits = self.edits.iter().filter(|it| &*it.name == name);
        // Also those that have changed nothing. They know what they have found, and the file has another time now.
        let edits: Vec<&Edit> = edits.filter(|it| it.has_worked).collect();
        let edit = |it: &&Edit| {
            it.has_changed().then(|| Piece {
                who: Who::Edit,
                before: it.before.clone(),
                after: it.after.clone(),
                at: Some(it.ended),
                differences: it.difference.clone().into_iter().collect(),
            })
        };
        let Some(first) = self.looks.first().filter(|_| looks.knows(name)) else {
            // Git ignores it, or it's somewhere else.
            return (None, edits.iter().filter_map(edit).collect());
        };

        enum Event<'a> {
            Edit(&'a Edit),
            Look(usize, &'a Look),
        }
        // While an edit was changing it, a look may have seen it before or after that. The edit knows better.
        let is_clear = |look: &Look| {
            let mut edits = edits.iter();
            !edits.any(|it| it.begun <= look.ended && it.ended >= look.begun)
        };
        // The first one only says something new if there was an edit before it. Nobody looks while an edit is at work, so
        // it was also before it if both are in the same millisecond.
        let is_late = edits.first().is_some_and(|it| it.ended <= first.begun);
        let seen = self.looks.iter().enumerate().skip(usize::from(!is_late));
        let seen = seen.filter(|(_, look)| is_clear(look));
        let mut events: Vec<(Timestamp, Event)> = edits
            .iter()
            .map(|it| (it.begun, Event::Edit(it)))
            .chain(seen.map(|(at, look)| (look.begun, Event::Look(at, look))))
            .collect();
        events.sort_by_key(|(at, event)| (*at, matches!(event, Event::Look(..))));

        let found = edits.first().filter(|it| it.before.is_some());
        let mut known = looks.state(0, name).filter(|_| !is_late).cloned();
        if !known.as_ref().is_some_and(Option::is_some)
            && !self.clock_was_set_back
            && let Some(edit) = found
            && let Some(at) = edit.found_since(true)
            && at.0 + BLUR < first.begun.0
        {
            // It was there, and nobody has touched it since. So either Git ignores it, or nothing was different.
            known = Some(edit.before.clone());
        }
        let Some(mut known) = known.or_else(|| Some(edits.first()?.before.clone())) else {
            return (None, Vec::new());
        };
        let (mut since, mut is_old) = (first.begun, first.is_old);
        let (mut before, mut pieces) = (None, Vec::new());
        for (time, event) in events {
            let mut born = None;
            let (state, at, until) = match &event {
                Event::Edit(edit) => {
                    let at = edit.found_since(known.is_none());
                    (&edit.before, at, edit.begun)
                }
                Event::Look(index, look) => {
                    let change = look.changes.get(name);
                    let at = change.and_then(|change| change.since(known.is_none()));
                    born = change.and_then(|change| change.born);
                    match looks.state(*index, name) {
                        Some(state) => (state, at, look.ended),
                        // It's the same as ever.
                        None => continue,
                    }
                }
            };
            if !is_same(state, &known) {
                let is_look = matches!(event, Event::Look(..));
                // It was still another one then, so that's the time of something else, see [`Change::at`].
                let at = at.filter(|at| !self.clock_was_set_back && *at >= since);
                let piece = |who| Piece {
                    who,
                    before: known.clone(),
                    after: state.clone(),
                    at,
                    differences: Vec::new(),
                };
                // What has happened before this turn isn't a part of it. If somebody has looked since then, it can't be that
                // old. It only seems so if the disk is behind the clock.
                let is_before = |at: Timestamp| {
                    let states = (&known, state);
                    at.0 + BLUR < self.begun.0
                        && !self.may_be_copy(name, states, at, until, originals)
                };
                if (is_old || !is_look) && at.is_some_and(is_before) {
                    before = Some(piece(Who::Between));
                } else {
                    let window = Window {
                        since,
                        until,
                        is_old,
                        born,
                    };
                    let who = self.who(name, &known, state, at, &window, originals);
                    pieces.push(piece(who));
                }
            }
            known = state.clone();
            if let Event::Edit(it) = event {
                pieces.extend(edit(&it));
                known = it.after.clone();
            }
            (since, is_old) = (time, false);
        }
        (before, pieces)
    }

    /// Who has made a difference that no edit of this turn explains? `at` is when the file has got to `after`.
    fn who(
        &self,
        file: &str,
        before: &State,
        after: &State,
        at: Option<Timestamp>,
        window: &Window,
        originals: &Originals,
    ) -> Who {
        let is_it = |it: &&Edit| {
            it.has_worked
                && *it.name == *file
                && window.since.0 <= it.ended.0 + BLUR
                && it.begun.0 <= window.until.0 + BLUR
                && is_same(&it.before, before)
                && is_same(&it.after, after)
        };
        if let Some(edit) = self.other_edits.iter().find(is_it) {
            return match &edit.by {
                Some(by) => Who::Agent(by.clone()),
                None => Who::Undone,
            };
        }
        let is_gone = after.is_none();
        if at.is_none() && (is_gone || self.clock_was_set_back) {
            return Who::Unknown;
        }
        let (background, calls): (Vec<&Command>, Vec<&Command>) =
            self.commands.iter().partition(|it| it.goes_on);
        let changing = |it: &&Command| !it.changes_nothing;
        let in_window = |it: &&Command| it.begun <= window.until && it.ended_after(window.since);
        let mut ran = calls.iter().copied().filter(changing).filter(in_window);
        let newest = ran.next_back();
        let copies = |it: &Command| self.copies_keep_time && it.copies();
        let edited = |it: &Edit, at: Timestamp| {
            it.has_worked && it.begun.0 <= at.0 + BLUR && at.0 <= it.ended.0 + BLUR
        };
        // Without a time, somebody has put a copy there. That's also so if it has the time of an edit that has made the same
        // in another file.
        let is_from_edit = |at| {
            let mut edits = self.edits.iter().chain(&self.other_edits);
            edits.any(|it| *it.name != *file && edited(it, at) && is_same(&it.after, after))
        };
        let is_surely_copy =
            at.is_none_or(|at| self.copies_keep_time && before.is_some() && is_from_edit(at));
        let states = (before, after);
        let may_be_copy = |at| self.may_be_copy(file, states, at, window.until, originals);
        let may_be_copy = at.is_none_or(may_be_copy);
        // If it was made while the last command ran, it is from that, also if that has copied it. Otherwise, it can be from
        // any of them, or from somebody else.
        let is_from_then = at.is_some_and(|at| {
            let is_quick = self.idle(&calls, at, window.until) <= QUICKEST;
            is_quick && newest.is_some_and(|it| it.ran_at(at))
        });
        let is_copy = may_be_copy && !is_from_then;
        let at = at.filter(|_| !is_copy).unwrap_or_else(|| {
            let ended = newest.and_then(|it| it.ended);
            ended.map_or(window.until, |ended| ended.min(window.until))
        });
        // What the agent has done meanwhile may be missing here.
        let was_absent = self.was_absent(window.since, window.until);
        let ran: Vec<&Command> = calls.iter().copied().filter(|it| it.ran_at(at)).collect();
        // All since the look before, up to then. Nobody has looked in between, so nobody knows what each of them has done.
        // And if one of them copies something after that, nobody can see it. So then, it's up to that one.
        let copying = calls
            .iter()
            .filter(|it| copies(it) && it.begun <= window.until);
        let latest = copying.map(|it| it.begun).fold(at, Timestamp::max);
        let until_then = calls.iter().copied().filter(|it| {
            let is_earlier = it.begun <= latest || it.ran_at(at);
            is_earlier && it.ended_after(window.since)
        });
        let until_then: Vec<&Command> = until_then.collect();
        let earlier = until_then.iter().copied().rfind(|it| !it.ran_at(at));
        let Some(first) = ran.first() else {
            if let (true, Some(earlier)) = (is_gone, earlier) {
                // It was gone by then at the latest, but nobody knows since when.
                return Who::Maybe(earlier.name.clone());
            }
            // Something in the background only counts if nothing else was at work.
            let in_background = background.iter().rfind(|it| it.ran_at(at));
            return match (in_background, earlier) {
                (Some(command), _) => Who::Maybe(command.name.clone()),
                _ if was_absent => Who::Unknown,
                (None, Some(command)) => Who::OtherAfter(command.name.clone()),
                (None, None) => Who::Other,
            };
        };
        let can_be: Vec<&Command> = until_then.iter().copied().filter(changing).collect();
        let Some(last) = ran.iter().copied().rfind(changing) else {
            return Who::Maybe(first.name.clone());
        };
        let name = match can_be[..] {
            [] | [_] => last.name.clone(),
            [one, two] => format!("{}; {}", one.name, two.name).into(),
            [one, ..] => format!("{}; …", one.name).into(),
        };
        // The next one may have begun just before that, as far as the disk can tell. But something else ran then.
        let is_early = at < last.begun && first.begun < last.begun && first.changes_nothing;
        let (_, short) = file.rsplit_once('/').unwrap_or(("", file));
        let names_it = |it: &&Command| it.brings || it.text.contains(short);
        // Most commands don't copy anything, and somebody else can have done it at the same time.
        let has_copied = |it: &&Command| {
            let is_over = it.ended.is_some_and(|ended| ended <= window.until);
            copies(it) && names_it(it) && is_over
        };
        let is_clear = match is_copy {
            // Otherwise, its time can be true, and then it's only the original that the command names.
            true => is_surely_copy && can_be.iter().any(has_copied),
            false => !is_gone || can_be.iter().any(names_it),
        };
        if !is_clear {
            return Who::Maybe(name);
        }
        let others = || {
            let mut commands = self.other_commands.iter().filter(|it| !it.goes_on);
            let copied = |it: &Command| at < it.begun && it.begun <= window.until && copies(it);
            let mut edits = self.other_edits.iter().filter(|it| *it.name == *file);
            commands.any(|it| it.ran_at(at) || copied(it)) || edits.any(|it| edited(it, at))
        };
        // Since the last look, somebody else can have changed it, too. But not if it only exists since then.
        let is_from_then = |born| before.is_none() && can_be.iter().any(|it| it.ran_at(born));
        let until = if is_copy { window.until } else { at };
        let has_gap = window.is_old || self.idle(&calls, window.since, until) > LONGEST_GAP;
        let has_gap = has_gap && !window.born.is_some_and(is_from_then);
        if others() || was_absent || is_early || has_gap {
            return Who::Maybe(name);
        }
        match can_be.iter().all(|it| it.brings) {
            true => Who::Git(name),
            false => Who::Command(name),
        }
    }

    /// Whether somebody may have copied another file over this one after that time. On Windows, a copy has the time of the
    /// last change of its original. So that one says nothing then.
    fn may_be_copy(
        &self,
        file: &str,
        (before, after): (&State, &State),
        at: Timestamp,
        until: Timestamp,
        originals: &Originals,
    ) -> bool {
        if !self.copies_keep_time {
            return false;
        }
        let (_, short) = file.rsplit_once('/').unwrap_or(("", file));
        let mut commands = self.commands.iter().chain(&self.other_commands);
        let is_named = commands.any(|it| {
            let is_later = at < it.begun && it.begun <= until;
            is_later && it.copies() && it.text.contains(short)
        });
        // A new one also has the time when it was made, and that one is always right.
        is_named || before.is_some() && originals.have(file, after, at)
    }

    /// Whether there was a crash between these two. The next host is there from the last moment of it on.
    fn was_absent(&self, from: Timestamp, to: Timestamp) -> bool {
        let mut absences = self.absences.iter();
        absences.any(|(since, until)| *since <= to && from < *until)
    }

    /// For how long none of these ran between the two times.
    fn idle(&self, calls: &[&Command], since: Timestamp, until: Timestamp) -> u64 {
        let busy = calls.iter().map(|it| {
            let end = it.ended.unwrap_or(until).min(until);
            end.0.saturating_sub(it.begun.max(since).0)
        });
        until.0.saturating_sub(since.0).saturating_sub(busy.sum())
    }

    /// What has changed since a check began.
    ///
    /// What counts is the first look after it, also if others have begun in between, because a look makes way for the
    /// next call.
    fn since(&self, command: &Command, check: &Check, originals: &Originals) -> Since {
        if self.clock_was_set_back {
            return None;
        }
        let looks = Looks(&self.looks);
        // The agent does one thing after the other. So whatever has happened before the end of the last one has happened
        // before this one, even if the disk is a bit behind the clock.
        let own = self.commands.iter().filter(|it| !it.goes_on);
        let own = own.filter_map(|it| it.ended);
        let own = own.chain(self.edits.iter().map(|it| it.ended));
        let last = own.filter(|ended| *ended <= command.begun).max();
        let is_before =
            |at: Timestamp| at.0 + BLUR < check.begun.0 || last.is_some_and(|last| at <= last);
        let edits = || self.edits.iter().chain(&self.other_edits);
        let later: Vec<&Edit> = edits()
            .filter(|it| it.has_changed() && !is_before(it.ended))
            .collect();
        let mut since = BTreeMap::new();
        if self.looks.is_empty() {
            since.extend(later.iter().map(|it| (it.name.clone(), true)));
            return Some(since);
        }
        let after = self.looks.iter().position(|it| it.begun >= check.ended)?;
        // If there was no time for one, only what was written since then is known, and when something has happened in
        // each folder.
        let before = self.looks.iter().rposition(|it| it.ended <= check.begun);
        let last = &self.looks[after];
        // A command that ran since the look before may have made files that no look has seen.
        let commands = self.commands.iter().chain(&self.other_commands);
        let mut commands = commands.filter(|it| !it.changes_nothing && !it.goes_on);
        let has_gap = before.is_none_or(|before| {
            let seen = self.looks[before].ended;
            commands.any(|it| it.begun < check.begun && it.ended_after(seen))
                || self.was_absent(seen, check.begun)
        });

        // New files that were made while the check ran are its own, such as a report, as far as anybody can tell.
        let mut own = BTreeSet::new();
        let between = self.looks[before.map_or(0, |before| before + 1)..=after].iter();
        for (name, change) in between.flat_map(|look| &look.changes) {
            let was_edited = edits().any(|it| {
                it.name == *name && is_before(it.ended) && is_same(&it.after, &change.after)
            });
            let states = (&change.before, &change.after);
            let may_be_copy = |at| self.may_be_copy(name, states, at, last.ended, originals);
            let at = change.since(change.before.is_none());
            let at = at.filter(|at| was_edited || !may_be_copy(*at));
            // Whatever is as new as the check may have come too late for it.
            if at.is_some_and(is_before) {
                continue;
            }
            let was_in_time = at.is_some_and(|at| at <= check.ended);
            let born_before = change.born.map(is_before);
            if !has_gap && was_in_time && born_before == Some(false) {
                own.insert(name);
                continue;
            }
            let is_new = change.before.is_none() && change.after.is_some();
            let is_certain = match is_new && was_in_time {
                // Whether it was there when the check began is only certain if it was made before that.
                true => born_before == Some(true),
                // If a file is gone, only the latest possible time is known.
                false => change.after.is_some() && at.is_some(),
            };
            *since.entry(name.clone()).or_default() |= is_certain;
        }
        // An edit knows what was in a file when the check began, also if no look has seen that.
        let known = edits().filter(|it| it.has_worked && is_before(it.ended));
        let known = known.filter(|it| before.is_none_or(|at| it.ended >= self.looks[at].begun));
        let known: BTreeMap<&Name, &Edit> = known.map(|it| (&it.name, it)).collect();
        for (name, edit) in known {
            let Some(state) = looks.state(after, name).filter(|_| looks.knows(name)) else {
                continue;
            };
            let written = last.written.get(name);
            let is_later = state.is_none() || written.is_some_and(|at| !is_before(*at));
            if is_later && !is_same(state, &edit.after) {
                *since.entry(name.clone()).or_default() |= state.is_some();
            }
        }
        // Written since, although the content is the same: it may have been another one while the check ran, as with
        // `git stash`.
        for (name, at) in &last.written {
            if !is_before(*at) && !own.contains(name) {
                // Without a look before, it can also be a new one that the check has made itself.
                let is_certain = before.is_some() || *at > check.ended;
                since.entry(name.clone()).or_insert(is_certain);
            }
        }
        // If such a file is gone again, only its folder tells.
        if has_gap {
            let edited = later.iter().filter(|it| it.ended >= check.ended);
            let edited: Vec<&Name> = edited.map(|it| &it.name).collect();
            let is_later = |at: Timestamp| match before {
                Some(_) => at >= check.ended,
                None => !is_before(at),
            };
            // Many agents clean up after a test. That's nobody's file either.
            let was_cleaned = |at: Timestamp| {
                let mut commands = self.commands.iter();
                commands.any(|it| it.ran_at(at) && are_named_in(&it.text))
            };
            let gone: Vec<Name> = last
                .folders
                .iter()
                .filter(|(_, at)| is_later(**at) && !was_cleaned(**at))
                .map(|(folder, _)| folder)
                .filter(|folder| {
                    let mut known = since.keys().chain(edited.iter().copied());
                    let is_gone =
                        |name: &str| looks.state(after, name).is_some_and(Option::is_none);
                    !known.any(|name| {
                        folder_of(name) == &***folder || is_in(name, folder) && is_gone(name)
                    })
                })
                .map(|folder| format!("{folder}/").into())
                .collect();
            since.extend(gone.into_iter().map(|folder| (folder, false)));
        }
        // What a look can't have seen in between, or at all.
        for edit in later {
            if edit.begun <= last.begun || !looks.knows(&edit.name) {
                since.insert(edit.name.clone(), true);
            }
        }
        // After that, only what isn't the same any more in the end.
        for name in looks.differences(after, self.looks.len() - 1) {
            since.insert(name.clone(), true);
        }
        Some(since)
    }
}

/// Which files have had which content, and when each of them has changed the last time.
#[derive(Default)]
struct Originals<'a>(HashMap<&'a Hash, Vec<(&'a Name, Option<Timestamp>)>>);

impl<'a> Originals<'a> {
    fn of(seen: &'a Seen) -> Self {
        let changes = seen.looks.iter().flat_map(|look| &look.changes);
        let changes = changes.map(|(name, it)| (name, &it.after, it.at));
        let edits = seen.edits.iter().chain(&seen.other_edits);
        let edits = edits.map(|it| (&it.name, &it.after, Some(it.ended)));
        let mut all = Self::default();
        for (name, state, last) in changes.chain(edits) {
            let hashes = state.iter().flat_map(File::hashes);
            hashes.for_each(|hash| all.0.entry(hash).or_default().push((name, last)));
        }
        all
    }

    /// Whether another file can be the original of this one. On Windows, no copy is newer than that.
    fn have(&self, file: &str, state: &State, at: Timestamp) -> bool {
        let hashes = state.iter().flat_map(File::hashes);
        let mut all = hashes.filter_map(|hash| self.0.get(hash)).flatten();
        all.any(|(name, last)| ***name != *file && last.is_none_or(|last| at <= last))
    }
}

/// The time between two looks.
struct Window {
    since: Timestamp,
    until: Timestamp,
    /// It began before the turn did.
    is_old: bool,
    /// When the file was made, if it's new.
    born: Option<Timestamp>,
}

fn folder_of(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn is_in(name: &str, folder: &str) -> bool {
    let rest = name.strip_prefix(folder);
    folder.is_empty() || rest.is_some_and(|rest| rest.starts_with('/'))
}

/// The same without what lies between two changes by the same one, and without what has changed nothing. That's also so for
/// several steps of the agent if the file is as it was before them again.
fn joined(all: Vec<Piece>) -> Vec<Piece> {
    let mut joined: Vec<Piece> = Vec::new();
    for piece in all {
        // What somebody can compare has to stay apart from everything else. Otherwise, a step would be missing.
        let is_next = |last: &Piece| {
            last.who == piece.who
                && is_same(&last.after, &piece.before)
                && last.differences.is_empty() == piece.differences.is_empty()
        };
        match joined.last_mut() {
            Some(last) if is_next(last) => {
                last.after = piece.after;
                last.at = piece.at;
                last.differences.extend(piece.differences);
            }
            _ => joined.push(piece),
        }
        let Some(end) = joined.last().map(|last| last.after.clone()) else {
            continue;
        };
        let own = joined.iter().rev().take_while(|it| it.who.is_own());
        let own = own.count();
        let mut own = joined.len() - own..joined.len();
        if let Some(begun) = own.find(|at| is_same(&joined[*at].before, &end)) {
            joined.truncate(begun);
        }
    }
    joined.retain(|piece| !is_same(&piece.before, &piece.after));
    joined
}
