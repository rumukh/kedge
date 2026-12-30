//! Finds a text in a chat: everything that people can read there, also if it's in something that's
//! closed at the moment.
//!
//! An [`Index`] has all of these texts. Filling it and looking through it is something for another
//! thread, because a chat can be long. [`Document::copies`](crate::document::Document::copies) says
//! what's new for it. A [`Search`] is what somebody looks for, and where they are.

use std::{
    collections::{HashMap, HashSet},
    mem,
    ops::Range,
};

use ahp_types::commands::ResourceReadResult;

use crate::{
    call::{Detail, LOADING, Role},
    contents::{Contents, Read},
    document::{Content, Copies, Copy, Key, Piece, Row, Source, What},
    rich::Rich,
    select,
};

/// Nobody goes through more hits than this. But a single letter is what people type first.
const MOST_HITS: usize = 100_000;

/// The title of a call has only one line. Whatever comes after this many bytes may not fit.
const SEEN_OF_TITLE: usize = 60;

/// Two texts that start with the same words aren't the same by accident if it's as many bytes as
/// this.
const LEAST_COMMON: usize = 20;

/// What somebody looks for. It doesn't matter whether letters are large or small.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query(String);

impl Query {
    /// `None` if there's nothing to look for.
    pub fn new(text: &str) -> Option<Self> {
        let mut plain = Plain::default();
        plain.add(text);
        (!plain.text.is_empty()).then_some(Self(plain.text))
    }

    /// Where it is in the text of a row, see [`select::Place`]. At most so many.
    pub fn places(&self, content: &Content, most: usize) -> Vec<Range<usize>> {
        let mut places = Vec::new();
        for (start, text) in texts(content) {
            let mut plain = Plain::default();
            plain.add(text.text());
            let hits = plain.text.match_indices(&self.0);
            let hits = hits.map(|(at, hit)| {
                start + plain.original(at)..start + plain.original(at + hit.len())
            });
            places.extend(hits.take(most - places.len()));
        }
        places
    }

    /// Whether it's at this place of a row.
    pub fn is_at(&self, content: &Content, at: &Range<usize>) -> bool {
        texts(content).iter().any(|(start, text)| {
            let text = at
                .start
                .checked_sub(*start)
                .and_then(|from| text.text().get(from..at.end - start));
            let mut plain = Plain::default();
            plain.add(text.unwrap_or_default());
            plain.text == self.0
        })
    }
}

/// A text with only small letters, and as people type it: models like to write `doesn’t`, `non‑empty`
/// or `10 000` with characters that no keyboard has. The end of a line is a space.
#[derive(Default)]
struct Plain {
    text: String,
    /// The places behind all characters that have become shorter, and by how many bytes the text up to
    /// there has.
    shorter: Vec<(usize, usize)>,
}

impl Plain {
    fn add(&mut self, text: &str) {
        self.text.reserve(text.len());
        for char in text.chars() {
            let plain = match char {
                '\n' => ' ',
                _ if char.is_ascii() => char.to_ascii_lowercase(),
                '\u{2018}'..='\u{201b}' => '\'',
                '\u{201c}'..='\u{201f}' => '"',
                // Hyphens, dashes, and the sign for minus.
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                '\u{a0}' | '\u{2000}'..='\u{200a}' | '\u{202f}' => ' ',
                _ => small(char),
            };
            self.text.push(plain);
            let less = char.len_utf8() - plain.len_utf8();
            if less > 0 {
                let before = self.shorter.last().map_or(0, |(_, less)| *less);
                self.shorter.push((self.text.len(), before + less));
            }
        }
    }

    /// Where a place was in the texts that were added.
    fn original(&self, at: usize) -> usize {
        let before = self.shorter.partition_point(|(place, _)| *place <= at);
        let less = before.checked_sub(1).map_or(0, |last| self.shorter[last].1);
        at + less
    }
}

/// Those that would get longer stay as they are.
fn small(char: char) -> char {
    let mut small = char.to_lowercase();
    match (small.next(), small.next()) {
        // Most people write the first one as the second one.
        (Some('ё'), None) => 'е',
        // It's the same letter at the end of a word.
        (Some('ς'), None) => 'σ',
        (Some(small), None) if small.len_utf8() <= char.len_utf8() => small,
        _ => char,
    }
}

/// What people read in a row, and where that starts.
fn texts(content: &Content) -> Vec<(usize, &Rich)> {
    match content {
        // They only say what comes below them.
        Content::Line(line) if !matches!(line.what, What::Call(_)) => Vec::new(),
        Content::Detail(Detail::Note(note)) if note.text() == LOADING => Vec::new(),
        content => select::texts(content),
    }
}

/// A place where something was found, in the text of a row. The row may only be there when what it's in
/// is open, see [`Document::uncover`](crate::document::Document::uncover).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub key: Key,
    pub at: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// From the start of the chat to its end.
    pub hits: Vec<Hit>,
    /// How many of them are before the place where somebody is. `None` if nobody has read that turn yet.
    pub before: Option<usize>,
    /// There are even more of them, further up.
    pub is_cut: bool,
}

/// All texts of a chat.
#[derive(Default)]
pub struct Index {
    turns: Vec<Turn>,
    /// Only those that nobody has read yet.
    contents: Contents,
    wanted: Vec<Read>,
    /// The names of those that have come since the last time.
    arrived: HashSet<String>,
}

#[derive(Default)]
struct Turn {
    number: u32,
    parts: Vec<Part>,
    is_read: bool,
    /// It's different by now, and nobody has had a look at that yet.
    new: Option<Copy>,
}

struct Part {
    number: u32,
    source: Source,
    text: Text,
    /// What it's made of, and the names of the large contents that are missing in there.
    missing: Option<(Piece, Vec<String>)>,
}

impl Part {
    fn new(piece: Piece, contents: &mut Contents) -> Self {
        let mut part = Self {
            number: piece.number,
            source: piece.source.clone(),
            text: Text::default(),
            missing: None,
        };
        part.read(piece, contents);
        part
    }

    fn read(&mut self, mut piece: Piece, contents: &mut Contents) {
        let (rows, mut missing) = piece.rows(contents);
        self.text = Text::new(&rows);
        missing.retain(|name| contents.is_coming(name));
        self.missing = (!missing.is_empty()).then_some((piece, missing));
    }

    /// Reads it again if some of these are what's missing.
    fn complete(&mut self, arrived: &HashSet<String>, contents: &mut Contents) {
        let is_it =
            |(_, missing): &mut (_, Vec<String>)| missing.iter().any(|name| arrived.contains(name));
        if let Some((piece, _)) = self.missing.take_if(is_it) {
            self.read(piece, contents);
        }
    }
}

impl Index {
    /// Takes what's new. That's no work, see [`Self::work`].
    pub fn take(&mut self, copies: Copies) {
        let numbers = self.turns.iter().map(|turn| turn.number);
        if !numbers.eq(copies.order.iter().copied()) {
            let turns = mem::take(&mut self.turns).into_iter();
            let mut turns: HashMap<u32, Turn> = turns.map(|turn| (turn.number, turn)).collect();
            let turns = copies.order.iter().map(|number| {
                turns.remove(number).unwrap_or_else(|| Turn {
                    number: *number,
                    ..Turn::default()
                })
            });
            self.turns = turns.collect();
        }
        let mut turns = self.turns.iter_mut().rev();
        for copy in copies.turns {
            // They're in the same order.
            if let Some(turn) = turns.find(|turn| turn.number == copy.turn) {
                turn.new = Some(copy);
            }
        }
    }

    /// The large contents that aren't in what [`Document::copies`](crate::document::Document::copies)
    /// says, those of the last turns first. Whatever somebody has loaded comes back with
    /// [`Self::loaded`].
    pub fn take_wanted(&mut self) -> Vec<Read> {
        mem::take(&mut self.wanted)
    }

    /// That's no work either.
    pub fn loaded(&mut self, read: &Read, result: ResourceReadResult) {
        self.contents.loaded(read, Ok(result));
        let more = self.contents.take_wanted();
        if more.is_empty() {
            self.arrived.insert(read.name());
        }
        self.wanted.extend(more);
    }

    /// Reads what's new, from the last turn to the first one, until that's enough. Returns whether
    /// everything is done.
    pub fn work(&mut self, is_enough: impl Fn() -> bool) -> bool {
        let contents = &mut self.contents;
        let mut is_done = true;
        for turn in self.turns.iter_mut().rev() {
            if !is_done {
                break;
            }
            if let Some(new) = turn.new.take() {
                turn.is_read = true;
                let mut old = mem::take(&mut turn.parts).into_iter();
                turn.parts.reserve(new.parts.len());
                for piece in new.parts {
                    // They stay in their order, too.
                    let same = |it: &Part| it.number == piece.number;
                    let same = old.as_slice().iter().position(same);
                    let same = same.and_then(|same| old.nth(same));
                    let same = same.filter(|same| same.source.is_same(&piece.source));
                    turn.parts
                        .push(same.unwrap_or_else(|| Part::new(piece, contents)));
                }
                is_done = !is_enough();
            }
            for part in turn.parts.iter_mut().filter(|_| !self.arrived.is_empty()) {
                part.complete(&self.arrived, contents);
                is_done = is_done && !is_enough();
            }
        }
        self.wanted.extend(contents.take_wanted());
        if is_done {
            for name in self.arrived.drain() {
                contents.forget(&name);
            }
        }
        is_done
    }

    /// Looks through everything. `from` is the place where somebody is. Returns `None` if nobody wants
    /// to know it any more.
    pub fn find(
        &self,
        query: &Query,
        from: Option<(Key, usize)>,
        is_over: impl Fn() -> bool,
    ) -> Option<Found> {
        let from = from.map_or(Some(Rank::default()), |(key, at)| self.rank(key, at));
        let mut found = Found::default();
        let mut before = 0;
        // If there are too many, those at the end count more.
        'chat: for (number, turn) in self.turns.iter().enumerate().rev() {
            if is_over() {
                return None;
            }
            for (part_number, part) in turn.parts.iter().enumerate().rev() {
                let first = found.hits.len();
                part.text.find(query, |text, _, hit| {
                    let rank = (number, part_number, text, hit.at.start);
                    before += usize::from(from.is_some_and(|from| rank < from));
                    found.hits.push(hit);
                });
                found.hits[first..].reverse();
                if found.hits.len() >= MOST_HITS {
                    found.is_cut = true;
                    break 'chat;
                }
            }
        }
        found.hits.reverse();
        found.before = from.map(|_| before);
        Some(found)
    }

    /// Where a place is compared to all others. `None` if nobody has read that turn yet.
    fn rank(&self, key: Key, at: usize) -> Option<Rank> {
        let mut turns = self.turns.iter().enumerate();
        let Some((turn, all)) = turns.find(|(_, turn)| turn.number == key.turn()) else {
            // It's gone, and only whoever is at the end can see that happen.
            return Some((self.turns.len(), 0, 0, 0));
        };
        if !all.is_read {
            return None;
        }
        let parts = &all.parts;
        if key.is_end_of_turn() {
            return Some((turn, parts.len(), 0, 0));
        }
        let Some(part) = parts.iter().position(|part| part.number == key.part()) else {
            return Some((turn, 0, 0, 0));
        };
        let mut starts = parts[part].text.starts.iter();
        // Otherwise, it's something that nobody can find, such as an image.
        let text = starts.rposition(|start| start.key == key && start.start <= at);
        Some(text.map_or((turn, part, 0, 0), |text| (turn, part, text, at)))
    }
}

/// The numbers of a turn, of a part in there, and of a text in that, and the place in the row.
type Rank = (usize, usize, usize, usize);

/// The texts of a part.
#[derive(Default)]
struct Text {
    /// All of them. There's a line end behind each one, so nothing goes from one to the next.
    plain: Plain,
    starts: Vec<Start>,
    /// What begins in these places doesn't count, see [`Self::skip_repeated`].
    skipped: Vec<Range<usize>>,
}

struct Start {
    at: usize,
    /// The row, and where this starts in its text.
    key: Key,
    start: usize,
}

impl Text {
    fn new(rows: &[Row]) -> Self {
        let mut text = Self::default();
        for row in rows {
            // Whether it's a list of values, for those that can repeat the title.
            let is_list = match &*row.content {
                Content::Detail(Detail::Caption(_)) => Some(false),
                Content::Detail(Detail::Code { role, .. }) => match role {
                    Role::Command => Some(false),
                    Role::Values => Some(true),
                    Role::Output | Role::File => None,
                },
                _ => None,
            };
            let mut lines = Vec::new();
            for (start, part) in texts(&row.content) {
                let (at, key) = (text.plain.text.len(), row.key);
                text.starts.push(Start { at, key, start });
                for line in part.text().split_inclusive('\n') {
                    let at = text.plain.text.len();
                    text.plain.add(line);
                    if is_list.is_some() {
                        let end = text.plain.text.len() - usize::from(line.ends_with('\n'));
                        lines.push(at..end);
                    }
                }
                text.plain.text.push('\n');
            }
            if let Some(is_list) = is_list {
                text.skip_repeated(&lines, is_list);
            }
        }
        text
    }

    /// What a call is about is in its title, and often in there once more: the command, or the name of
    /// the file. Finding everything twice would only be in the way. So it counts where people see it
    /// without opening the call. If the title is too long for that, it's the other place.
    fn skip_repeated(&mut self, lines: &[Range<usize>], is_list: bool) {
        let title = self.starts.get(1).map_or(0, |second| second.at);
        let Some(title) = self.plain.text[..title].strip_suffix('\n') else {
            return;
        };
        let mut skipped = Vec::new();
        for place in lines {
            let line = &self.plain.text[place.clone()];
            let value = line.find(": ").filter(|_| is_list).map_or(0, |end| end + 2);
            if let Some((in_title, in_line, length)) = common(title, &line[value..]) {
                let seen = SEEN_OF_TITLE.saturating_sub(in_title).min(length);
                let start = place.start + value + in_line;
                skipped.push(start..start + seen);
                skipped.push(in_title + seen..in_title + length);
            }
        }
        self.skipped
            .extend(skipped.into_iter().filter(|it| !it.is_empty()));
    }

    /// Calls `found` for each hit, with the number of its text and its place in [`Self::plain`].
    fn find(&self, query: &Query, mut found: impl FnMut(usize, usize, Hit)) {
        let mut number = 0;
        for (at, hit) in self.plain.text.match_indices(&query.0) {
            if self.skipped.iter().any(|skipped| skipped.contains(&at)) {
                continue;
            }
            while self.starts.get(number + 1).is_some_and(|it| it.at <= at) {
                number += 1;
            }
            let start = &self.starts[number];
            let before = self.plain.original(start.at);
            let place = |at| start.start + self.plain.original(at) - before;
            let hit = Hit {
                key: start.key,
                at: place(at)..place(at + hit.len()),
            };
            found(number, at, hit);
        }
    }
}

/// What a title and a line of the call have in common: where that is in both of them, and how long it
/// is.
fn common(title: &str, line: &str) -> Option<(usize, usize, usize)> {
    if line.is_empty() {
        return None;
    }
    if let Some(at) = title.find(line) {
        return Some((at, 0, line.len()));
    }
    // It starts with what the call does, such as `Read`.
    let object = title.find(' ')? + 1;
    let (at, object) = (object, &title[object..]);
    // The title has a shorter name of the same file.
    if !object.is_empty() && line.ends_with(object) {
        return Some((at, line.len() - object.len(), object.len()));
    }
    let same = object.bytes().zip(line.bytes());
    let same = same.take_while(|(one, other)| one == other).count();
    (same >= LEAST_COMMON).then_some((at, 0, same))
}

/// What somebody looks for in a chat, and at which hit they are.
#[derive(Debug, Default)]
pub struct Search {
    query: Option<Query>,
    /// Where they started, or the last hit that they went to. What they type is looked for from here on.
    from: Option<(Key, usize)>,
    /// They've seen what's there already, so they want the next one or the one before.
    leaves: Option<bool>,
    /// `None` until somebody has looked for this query.
    found: Option<Found>,
    current: Option<usize>,
    /// How far they want to go as soon as there are enough hits. It's negative for the ones before.
    steps: isize,
    /// There can be others above the first one.
    is_looking: bool,
}

impl Search {
    /// Returns whether it's another query than before.
    pub fn set_text(&mut self, text: &str) -> bool {
        let query = Query::new(text);
        let is_new = query != self.query;
        if is_new {
            self.query = query;
            self.start_again();
        }
        is_new
    }

    /// Forgets what was found, so that it begins at the start again.
    pub fn start_again(&mut self) {
        *self = Self {
            query: self.query.take(),
            from: self.from,
            ..Self::default()
        };
    }

    /// The user is here now. So whatever they type next is looked for from here on.
    pub fn start_at(&mut self, from: Option<(Key, usize)>) {
        self.from = from;
    }

    /// The user has seen what's at the start, and wants the next one after that, or the one before. Only
    /// before anything is found.
    pub fn leave_start(&mut self, is_next: bool) {
        self.leaves = Some(is_next);
    }

    pub fn query(&self) -> Option<&Query> {
        self.query.as_ref()
    }

    /// For [`Index::find`].
    pub fn from(&self) -> Option<(Key, usize)> {
        let current = self.current();
        current.map(|hit| (hit.key, hit.at.start)).or(self.from)
    }

    /// Takes what somebody has found for a query. `is_looking` says that there can still be more. Returns
    /// whether that leads the user to a hit.
    pub fn take(&mut self, query: &Query, found: Found, is_looking: bool) -> bool {
        if self.query.as_ref() != Some(query) {
            return false;
        }
        let before = self.current().cloned();
        let same = before.as_ref().and_then(|hit| {
            // Usually, nothing has changed before it.
            let guess = found.before;
            let guess = guess.filter(|guess| found.hits.get(*guess) == Some(hit));
            guess.or_else(|| found.hits.iter().position(|it| it == hit))
        });
        let last = found.hits.len().checked_sub(1);
        let nearest = found.before.zip(last);
        self.current = same.or(nearest.map(|(before, last)| before.min(last)));
        self.is_looking = is_looking;
        self.found = Some(found);
        let is_first = before.is_none() && self.current.is_some();
        if is_first && let Some(is_next) = self.leaves.take() {
            let current = self.current().map(|hit| (hit.key, hit.at.start));
            // Without any hit after the start, it's the one before it already.
            let is_before = nearest.is_some_and(|(before, last)| before > last);
            self.steps += match is_next {
                true => isize::from(current == self.from),
                false => -isize::from(!is_before),
            };
        }
        self.walk() || is_first
    }

    /// Goes to the next hit or to the one before. After the last one comes the first one again, but only
    /// if nothing can come above that any more. Returns whether the user is there. If not, they are as
    /// soon as it's found.
    pub fn step(&mut self, is_next: bool) -> bool {
        let step = if is_next { 1 } else { -1 };
        if self.found.is_none() {
            // They're faster than the search.
            self.steps += step;
            return false;
        }
        if self.current.is_none() {
            return false;
        }
        // Whoever presses a key once more because nothing has happened doesn't want to miss one.
        self.steps = step;
        self.walk()
    }

    /// Goes as far as the user wants to. Returns whether they've arrived somewhere.
    fn walk(&mut self) -> bool {
        let count = self.found.as_ref().map_or(0, |found| found.hits.len());
        let mut has_gone = false;
        while let Some(current) = self.current.filter(|_| self.steps != 0) {
            let is_next = self.steps > 0;
            if !is_next && current == 0 && self.is_looking {
                break;
            }
            self.steps -= self.steps.signum();
            self.current = Some(match is_next {
                true => (current + 1) % count,
                false => (current + count - 1) % count,
            });
            has_gone = true;
        }
        if has_gone {
            self.from = self.from();
        }
        has_gone
    }

    pub fn current(&self) -> Option<&Hit> {
        self.found.as_ref()?.hits.get(self.current?)
    }

    /// The number of the current hit, how many there are, and whether there are even more. The number is
    /// 0 as long as the user isn't where they want to be.
    pub fn count(&self) -> Option<(usize, usize, bool)> {
        let found = self.found.as_ref()?;
        let current = self.current.filter(|_| self.steps == 0);
        let number = current.map_or(0, |current| current + 1);
        Some((number, found.hits.len(), found.is_cut))
    }
}

#[cfg(test)]
mod tests;
