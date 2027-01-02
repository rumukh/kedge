//! The way back: takes what an agent has done out of a text in which others have worked, too, or stops.
//!
//! It gets everything that a file was, from the beginning of a turn until now, and what should go of the steps in
//! between. It turns around exactly these differences, the last one first, and follows their lines through each step that
//! came later. Whoever only compares the beginning with the end can take a copy for the original.
//!
//! There's no disk in here. Everything follows from what's given.

use std::{
    collections::BTreeSet,
    iter,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};

use crate::state::{File, Hash};

/// Comparing takes longer the more there is. After this time, it finds more changes than there are, and then it's more
/// likely that it has to stop.
const TIME: Duration = Duration::from_secs(1);

/// With so many lines before it and after it, a place has to look like no other one.
const NEAR: usize = 3;

/// A text, line by line. Two lines are the same if they only end in another way, because a difference doesn't say
/// anything about that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text(Vec<Line>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    text: Arc<str>,
    end: End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// It's the last line, and there's nothing.
    Nothing,
    Unix,
    Windows,
    /// Nobody has said which one of them it is.
    Unknown,
}

/// What's compared of a line: its text, and whether nothing comes after it. `None` is where a text starts or ends.
type Key<'a> = Option<(&'a str, bool)>;

/// The lines that are different in two texts. One of them can be empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// A part of a difference, from one line that starts with `@@` to the next one. It has some lines around the blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The line with `@@`.
    pub head: Box<str>,
    /// Counted from 0.
    pub old: Range<usize>,
    pub new: Range<usize>,
    pub blocks: Vec<Block>,
}

/// Why nothing goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub why: Why,
    /// Where that is in the text as it is now, counted from 0. If it's empty, it's between two lines.
    pub lines: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Somebody has changed these lines since, or those next to them.
    Touched,
    /// Several places look like this, so nobody can tell which one of them is meant.
    Alike,
}

/// A place in a text, and the lines that should be there instead.
#[derive(Clone, Debug)]
struct Hunk {
    at: Range<usize>,
    lines: Vec<Line>,
    /// If lines repeat, nobody can tell which ones of them were meant. Then it's somewhere in here.
    low: usize,
    high: usize,
}

impl Text {
    /// `None` if it isn't text.
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let text = str::from_utf8(bytes)
            .ok()
            .filter(|text| !text.contains('\0'))?;
        let lines = text.split_inclusive('\n').map(|line| {
            let (text, end) = match line.strip_suffix('\n') {
                Some(line) => match line.strip_suffix('\r') {
                    Some(line) => (line, End::Windows),
                    None => (line, End::Unix),
                },
                None => (line, End::Nothing),
            };
            Line {
                text: text.into(),
                end,
            }
        });
        Some(Self(lines.collect()))
    }

    pub const fn nothing() -> Self {
        Self(Vec::new())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether these look the same to people.
    pub fn is_same(&self, other: &Self) -> bool {
        self.keys() == other.keys()
    }

    /// A line that nobody knows more about ends like the ones next to it.
    pub fn bytes(&self) -> Vec<u8> {
        let Self(lines) = self;
        let is_known = |line: &&Line| matches!(line.end, End::Unix | End::Windows);
        let mut usual = lines.iter().find(is_known).map_or(End::Unix, |it| it.end);
        let mut bytes = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            bytes.extend_from_slice(line.text.as_bytes());
            let end = match line.end {
                End::Nothing if at + 1 == lines.len() => continue,
                End::Nothing | End::Unknown => usual,
                known => known,
            };
            usual = end;
            bytes.extend_from_slice(if end == End::Windows { b"\r\n" } else { b"\n" });
        }
        bytes
    }

    fn key(&self, at: usize) -> Key<'_> {
        let line = &self.0[at];
        Some((&line.text, line.end == End::Nothing))
    }

    fn keys(&self) -> Vec<Key<'_>> {
        (0..self.0.len()).map(|at| self.key(at)).collect()
    }

    fn keys_with_ends(&self) -> Vec<Key<'_>> {
        let keys = self.keys().into_iter();
        iter::once(None).chain(keys).chain([None]).collect()
    }

    /// The same, and lines can end in any way. Git has its own form of a text, and that's not how it's on the disk.
    pub fn with_any_ends(mut self) -> Self {
        for line in &mut self.0 {
            if line.end != End::Nothing {
                line.end = End::Unknown;
            }
        }
        self
    }

    /// The text with the ends of lines that it really had. `None` if it isn't this one.
    pub fn exactly(&self, file: &File) -> Option<Self> {
        let with = |end: End, all: bool| {
            let mut text = self.clone();
            for line in &mut text.0 {
                if line.end == End::Unknown || all && line.end != End::Nothing {
                    line.end = end;
                }
            }
            text
        };
        let is_it = |text: &Self| {
            let hash = Some(Hash::of(&text.bytes()));
            hash == file.hash || hash == file.on_windows
        };
        let mut all = [
            (End::Unix, false),
            (End::Windows, false),
            (End::Windows, true),
            (End::Unix, true),
        ]
        .into_iter();
        all.find_map(|(end, all)| Some(with(end, all)).filter(is_it))
    }

    /// What comes out if somebody makes this difference, or takes it back. `None` if it doesn't fit.
    pub fn after(&self, difference: &str, goes_back: bool) -> Option<Self> {
        let (gone, new) = if goes_back { ('+', '-') } else { ('-', '+') };
        let (mut lines, mut at) = (Vec::with_capacity(self.0.len()), 0);
        for (head, body) in parts(difference) {
            let (old_lines, new_lines) = ranges(head)?;
            let start = if goes_back {
                new_lines.start
            } else {
                old_lines.start
            };
            lines.extend_from_slice(self.0.get(at..start)?);
            at = start;
            for (sign, text, is_last) in body {
                let end = if is_last { End::Nothing } else { End::Unknown };
                if sign == new {
                    lines.push(Line {
                        text: text.into(),
                        end,
                    });
                    continue;
                }
                let is_it = at < self.0.len() && self.key(at) == Some((text, is_last));
                if !is_it || sign != gone && sign != ' ' {
                    return None;
                }
                if sign == ' ' {
                    lines.push(self.0[at].clone());
                }
                at += 1;
            }
        }
        lines.extend_from_slice(self.0.get(at..)?);
        Some(Self(lines))
    }

    fn put(&self, hunks: &[Hunk]) -> Self {
        let (mut lines, mut at) = (Vec::with_capacity(self.0.len()), 0);
        for hunk in hunks {
            lines.extend_from_slice(&self.0[at..hunk.at.start]);
            lines.extend_from_slice(&hunk.lines);
            at = hunk.at.end;
        }
        lines.extend_from_slice(&self.0[at..]);
        Self(lines)
    }
}

/// A line of a difference: what it starts with, its text, and whether it has no end.
type Signed<'a> = (char, &'a str, bool);

/// Each line with `@@`, and everything up to the next one.
fn parts(difference: &str) -> Vec<(&str, Vec<Signed<'_>>)> {
    let mut parts: Vec<(&str, Vec<Signed>)> = Vec::new();
    for line in difference.split_terminator('\n') {
        // In a difference, no other line starts with this.
        if line.starts_with("@@ ") {
            parts.push((line, Vec::new()));
            continue;
        }
        let Some((_, lines)) = parts.last_mut() else {
            continue;
        };
        match line.chars().next() {
            Some('\\') => lines
                .iter_mut()
                .next_back()
                .into_iter()
                .for_each(|it| it.2 = true),
            Some(sign) => lines.push((sign, &line[sign.len_utf8()..], false)),
            None => {}
        }
    }
    parts
}

/// Where a part of a difference is in both texts.
fn ranges(head: &str) -> Option<(Range<usize>, Range<usize>)> {
    let mut words = head.split(' ').skip(1);
    let mut range = |sign: char| {
        let word = words.next()?.strip_prefix(sign)?;
        let (start, length) = match word.split_once(',') {
            Some((start, length)) => (start, length.parse().ok()?),
            None => (word, 1),
        };
        let start: usize = start.parse().ok()?;
        // Without a line, it names the one before it.
        let start = start.checked_sub(usize::from(length > 0))?;
        Some(start..start + length)
    };
    Some((range('-')?, range('+')?))
}

/// All parts of a difference. `None` if nobody can read it.
pub fn sections(difference: &str) -> Option<Vec<Section>> {
    let sections = parts(difference).into_iter().map(|(head, lines)| {
        let (old, new) = ranges(head)?;
        let mut blocks: Vec<Block> = Vec::new();
        let (mut at, mut to) = (old.start, new.start);
        let mut is_in_block = false;
        for (sign, ..) in lines {
            if sign == ' ' {
                (at, to, is_in_block) = (at + 1, to + 1, false);
                continue;
            }
            if !std::mem::replace(&mut is_in_block, true) {
                blocks.push(Block {
                    old: at..at,
                    new: to..to,
                });
            }
            let block = blocks.last_mut()?;
            match sign {
                '-' => at += 1,
                '+' => to += 1,
                _ => return None,
            }
            (block.old.end, block.new.end) = (at, to);
        }
        let is_whole = (at, to) == (old.end, new.end);
        is_whole.then(|| Section {
            head: head.into(),
            old,
            new,
            blocks,
        })
    });
    sections.collect()
}

/// A difference without the parts that begin with these lines, and how many lines are new and gone in the rest. `None` if
/// nothing is left.
pub fn without_sections(difference: &str, heads: &BTreeSet<&str>) -> Option<(String, [u64; 2])> {
    let (mut text, mut counts, mut shift) = (String::new(), [0, 0], 0_i64);
    for (head, lines) in parts(difference) {
        let (old, new) = ranges(head)?;
        if heads.contains(head) {
            shift += old.len() as i64 - new.len() as i64;
            continue;
        }
        // In the new text, whatever comes after such a part is somewhere else now.
        let (before, after) = head.split_once(" +")?;
        let end = after.find([',', ' '])?;
        let start = after[..end].parse::<i64>().ok()? + shift;
        text += &format!("{before} +{start}{}\n", &after[end..]);
        for (sign, line, is_last) in lines {
            text += &format!("{sign}{line}\n");
            if is_last {
                text += "\\ No newline at end of file\n";
            }
            match sign {
                '+' => counts[0] += 1,
                '-' => counts[1] += 1,
                _ => {}
            }
        }
    }
    (!text.is_empty()).then_some((text, counts))
}

/// What's different in two texts.
pub fn blocks(old: &Text, new: &Text) -> Vec<Block> {
    let deadline = Some(Instant::now() + TIME);
    let (from, to) = (old.keys(), new.keys());
    let changes = capture_diff_slices_deadline(Algorithm::Patience, &from, &to, deadline);
    let changes = changes.iter().map(|change| change.as_tag_tuple());
    let changes = changes.filter(|(tag, ..)| *tag != DiffTag::Equal);
    changes.map(|(_, old, new)| Block { old, new }).collect()
}

impl Hunk {
    fn new(text: &Text, at: Range<usize>, lines: &[Line]) -> Self {
        let (mut low, mut high) = (at.start, at.end);
        if at.is_empty() != lines.is_empty() {
            let moved = if at.is_empty() {
                lines
            } else {
                &text.0[at.clone()]
            };
            // The same lines once more, before it or after it.
            let is_next = |place: usize, number: usize| {
                let line = &moved[number % moved.len()];
                text.key(place) == Some((&*line.text, line.end == End::Nothing))
            };
            let length = moved.len();
            while low > 0 && is_next(low - 1, length - 1 - (at.start - low) % length) {
                low -= 1;
            }
            while high < text.0.len() && is_next(high, high - at.start) {
                high += 1;
            }
        }
        Self {
            at,
            lines: lines.to_vec(),
            low,
            high,
        }
    }

    /// At the same place, or next to it.
    fn touches(&self, other: &Self) -> bool {
        self.low <= other.high && other.low <= self.high
    }

    /// The same after others have made these changes. None of them touches it.
    fn after(&self, others: &[Self]) -> Self {
        let before = others.iter().take_while(|it| it.at.end <= self.at.start);
        let (gone, new) = before.fold((0, 0), |(gone, new), it| {
            (gone + it.at.len(), new + it.lines.len())
        });
        let moved = |at: usize| at - gone + new;
        Self {
            at: moved(self.at.start)..moved(self.at.end),
            lines: self.lines.clone(),
            low: moved(self.low),
            high: moved(self.high),
        }
    }

    /// Whether another place that looks the same has come or gone with these changes of others. Then nobody can tell for
    /// certain whether it's still this one. `now` is where it is after them.
    fn has_twin(&self, old: &[Key], new: &[Key], changes: &[Block], now: usize) -> bool {
        // Only as far as nothing has changed.
        let before = changes.iter().rfind(|it| it.old.end <= self.at.start);
        let after = changes.iter().find(|it| it.old.start >= self.at.end);
        let start = before.map_or(0, |it| it.old.end + 1);
        let end = after.map_or(old.len(), |it| it.old.start + 1);
        let start = start.max((self.at.start + 1).saturating_sub(NEAR));
        let end = end.min(self.at.end + 1 + NEAR);
        let place = &old[start..end];
        let is_elsewhere = |keys: &[Key], own: usize, changed: fn(&Block) -> &Range<usize>| {
            let mut places = keys.windows(place.len()).enumerate();
            places.any(|(at, it)| {
                let is_changed = |block: &Block| {
                    let block = changed(block);
                    block.start + 1 < at + place.len() && at < block.end + 1
                };
                at != own && it == place && changes.iter().any(is_changed)
            })
        };
        let own = now + start - self.at.start;
        is_elsewhere(old, start, |it| &it.old) || is_elsewhere(new, own, |it| &it.new)
    }
}

/// Takes these blocks out of a file that has gone through these states. Each step leads from one state to the next one,
/// and its blocks are what's different in there. Only those that should go are given.
///
/// Returns what the file would be like now if they had never been there. Everything else that somebody has done stays.
pub fn take_out(states: &[Text], steps: &[(usize, Vec<Block>)]) -> Result<Text, Stop> {
    let mut all = states.to_vec();
    for (step, blocks) in steps.iter().rev() {
        let (old, new) = (&all[*step], &all[step + 1]);
        let hunks = blocks.iter().map(|block| {
            let lines = &old.0[block.old.clone()];
            Hunk::new(new, block.new.clone(), lines)
        });
        let hunks = hunks.collect();
        without(&mut all, step + 1, hunks).map_err(|stop| Stop {
            lines: follow(stop.lines, &all[all.len() - 1], &states[states.len() - 1]),
            ..stop
        })?;
    }
    Ok(all.pop().unwrap_or_default())
}

/// Puts these into the state with this number and into all later ones.
fn without(states: &mut [Text], at: usize, mut hunks: Vec<Hunk>) -> Result<(), Stop> {
    let mut old = states[at].clone();
    states[at] = old.put(&hunks);
    for at in at + 1..states.len() {
        let new = states[at].clone();
        let changes = blocks(&old, &new);
        let others = changes.iter().map(|block| {
            let lines = &new.0[block.new.clone()];
            Hunk::new(&old, block.old.clone(), lines)
        });
        let others: Vec<Hunk> = others.collect();
        let stop = |why, lines| Stop {
            why,
            lines: follow(lines, &new, &states[states.len() - 1]),
        };
        // The start and the end of a text look like no other line.
        let (old_keys, new_keys) = (old.keys_with_ends(), new.keys_with_ends());
        for hunk in &hunks {
            let touching = changes.iter().zip(&others);
            let touching = touching.filter(|(_, other)| other.touches(hunk));
            let lines = touching.map(|(block, _)| block.new.clone());
            if let Some(lines) = lines.reduce(|first, last| first.start..last.end) {
                return Err(stop(Why::Touched, lines));
            }
            let now = hunk.after(&others).at;
            if hunk.has_twin(&old_keys, &new_keys, &changes, now.start) {
                return Err(stop(Why::Alike, now));
            }
        }
        hunks = hunks.iter().map(|hunk| hunk.after(&others)).collect();
        states[at] = new.put(&hunks);
        old = new;
    }
    Ok(())
}

/// Where these lines are in another state. It's only for people, so if some are gone, the lines around them will do.
fn follow(lines: Range<usize>, old: &Text, new: &Text) -> Range<usize> {
    let changes = blocks(old, new);
    let place = |at: usize, is_end: bool| match changes.iter().rfind(|change| change.old.start < at)
    {
        None => at,
        Some(change) if change.old.end <= at => change.new.end + (at - change.old.end),
        Some(change) if is_end => change.new.end,
        Some(change) => change.new.start,
    };
    let start = place(lines.start, false);
    start..place(lines.end, true).max(start)
}
