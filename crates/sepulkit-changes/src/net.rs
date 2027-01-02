//! What several changes of a file come to, all in all.
//!
//! An agent often edits a file, lets a formatter run, and edits it again. Nobody wants to read each of these steps, and
//! together, their lines would be counted more than once. Only the differences are saved, and not the texts. But these
//! have all lines that were changed, and those around them. So that's enough to put them together.

use std::{borrow::Cow, collections::HashMap, ops::Range};

use sepulkit_tools::diff::Diff;

use crate::{
    rules::{Difference, Piece},
    state::is_same,
};

/// Nobody reads what's different in a longer one.
const MOST_LINES: usize = 200_000;

/// Stands for a line that nobody has seen. No text has it, because then it wouldn't count as one.
const UNSEEN: char = '\0';

/// A difference as people see it in a file.
pub struct Seen<'a> {
    pub difference: Cow<'a, Difference>,
    /// Which pieces it's about. If these are several, it's what they come to all in all.
    pub pieces: Range<usize>,
}

impl Seen<'_> {
    /// Whether all of it is from the agent. `pieces` are those that it was made from.
    pub fn is_own(&self, pieces: &[Piece]) -> bool {
        pieces[self.pieces.clone()].iter().all(|it| it.who.is_own())
    }
}

/// What people see as different in a file, one after the other. What nobody can compare is missing.
pub fn seen(pieces: &[Piece]) -> Vec<Seen<'_>> {
    let all = steps(pieces).into_iter();
    all.filter(|it| it.difference.text.is_some()).collect()
}

/// The same with what nobody can compare.
pub fn steps(pieces: &[Piece]) -> Vec<Seen<'_>> {
    let (mut all, mut at) = (Vec::new(), 0);
    while at < pieces.len() {
        let end = end_of_work(pieces, at);
        // Nobody wants to read each step of the same agent.
        if let Some(net) = net(&pieces[at..end]) {
            all.push(Seen {
                difference: Cow::Owned(net),
                pieces: at..end,
            });
            at = end;
            continue;
        }
        for piece in &pieces[at..end] {
            all.extend(piece.differences.iter().map(|difference| Seen {
                difference: Cow::Borrowed(difference),
                pieces: at..at + 1,
            }));
            at += 1;
        }
    }
    all
}

/// Up to where the agent was the only one at the file, from this piece on.
fn end_of_work(pieces: &[Piece], at: usize) -> usize {
    let is_known = |piece: &Piece| piece.who.is_own() && !piece.differences.is_empty();
    // For a file that Git ignores, nobody sees what has happened between two edits.
    let goes_on = |it: &&[Piece]| it.iter().all(is_known) && is_same(&it[0].after, &it[1].before);
    at + 1 + pieces[at..].windows(2).take_while(goes_on).count()
}

/// What all of this comes to, as one difference. `None` if it isn't all from the agent, or if there's nothing to put
/// together.
fn net(pieces: &[Piece]) -> Option<Difference> {
    if !pieces.iter().all(|piece| piece.who.is_own()) {
        return None;
    }
    let all: Vec<&Difference> = pieces.iter().flat_map(|piece| &piece.differences).collect();
    // Every key looks the same in there. So nobody would see that one has become another.
    if all.len() < 2 || all.iter().any(|it| it.hides_key()) {
        return None;
    }
    let all: Option<Vec<&str>> = all.iter().map(|it| it.text.as_deref()).collect();
    together(&all?)
}

/// These follow each other. `None` if they don't fit together.
fn together(changes: &[&str]) -> Option<Difference> {
    let mut file = File::default();
    for change in changes {
        file.change(change)?;
    }
    let (old, new) = (file.text(&file.old), file.text(&file.new));
    let Diff {
        text,
        added,
        removed,
    } = Diff::new(old.as_bytes(), new.as_bytes());
    // It's empty if somebody has changed nothing but the ends of lines, or if a new file is empty.
    let text = text.filter(|text| !text.contains(UNSEEN))?;
    Some(Difference {
        added: added as u64,
        removed: removed as u64,
        text: Some(text.into()),
    })
}

/// A file before and after some changes, as far as they say what's in it. Each line has a number, and keeps it for as long
/// as nobody changes it.
#[derive(Default)]
struct File {
    old: Vec<usize>,
    new: Vec<usize>,
    /// Without the end of the line, unless it has none.
    lines: HashMap<usize, String>,
    next: usize,
}

impl File {
    /// So many lines are there at least. Nobody has changed those at the end yet.
    fn grow(&mut self, length: usize) -> Option<()> {
        if length > MOST_LINES {
            return None;
        }
        while self.new.len() < length {
            self.old.push(self.next);
            self.new.push(self.next);
            self.next += 1;
        }
        Some(())
    }

    /// Says what's in a line. `None` if that's known already, and it's something else.
    fn know(&mut self, line: usize, text: &str) -> Option<()> {
        let known = self.lines.entry(line).or_insert_with(|| text.into());
        (known == text).then_some(())
    }

    fn change(&mut self, change: &str) -> Option<()> {
        let mut lines = change.split_terminator('\n').peekable();
        // The new lines, up to where the last change was.
        let (mut new, mut at) = (Vec::new(), 0);
        while let Some(head) = lines.next() {
            let (start, length) = old_range(head)?;
            if start < at {
                return None;
            }
            self.grow(start + length)?;
            new.extend_from_slice(&self.new[at..start]);
            at = start;
            while let Some(line) = lines.next_if(|line| !line.starts_with("@@ ")) {
                let (sign, text) = line.split_at_checked(1)?;
                // It stays a part of the line, because that's another one with an end.
                let end = lines.next_if(|line| line.starts_with('\\'));
                let text = match end {
                    Some(end) => format!("{text}\n{end}"),
                    None => text.to_owned(),
                };
                if sign == "+" {
                    self.lines.insert(self.next, text);
                    new.push(self.next);
                    self.next += 1;
                    continue;
                }
                let old = *self.new.get(at)?;
                self.know(old, &text)?;
                at += 1;
                if sign == " " {
                    new.push(old);
                }
            }
        }
        new.extend_from_slice(&self.new[at..]);
        self.new = new;
        Some(())
    }

    fn text(&self, lines: &[usize]) -> String {
        let mut text = String::new();
        for line in lines {
            match self.lines.get(line) {
                Some(known) => match known.split_once("\n\\") {
                    Some((known, _)) => text += known,
                    None => text = text + known + "\n",
                },
                None => text += &format!("{UNSEEN}{line}\n"),
            }
        }
        text
    }
}

/// Where a place begins in the old text, counted from 0, and how many lines it has there.
fn old_range(head: &str) -> Option<(usize, usize)> {
    let range = head.strip_prefix("@@ -")?.split(' ').next()?;
    let (start, length) = match range.split_once(',') {
        Some((start, length)) => (start, length.parse().ok()?),
        None => (range, 1),
    };
    let start: usize = start.parse().ok()?;
    // Without a line, it names the one before it.
    Some((start.checked_sub(usize::from(length > 0))?, length))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(old: &str, new: &str) -> Diff {
        Diff::new(old.as_bytes(), new.as_bytes())
    }

    fn all(steps: &[&str]) -> Option<Difference> {
        let each = steps.windows(2).map(|it| diff(it[0], it[1]).text.unwrap());
        let each: Vec<String> = each.collect();
        together(&each.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// What's really different between the first and the last one.
    fn is_right(steps: &[&str]) {
        let found = all(steps).unwrap_or_else(|| panic!("nothing for {steps:?}"));
        let real = diff(steps[0], steps[steps.len() - 1]);
        assert_eq!(found.text.as_deref(), real.text.as_deref(), "{steps:?}");
        let counts = (found.added as usize, found.removed as usize);
        assert_eq!(counts, (real.added, real.removed));
    }

    #[test]
    fn steps_become_one_difference() {
        is_right(&["a\nb\nc\n", "a\nB\nc\n", "a\nB!\nc\n"]);
        is_right(&["", "fn main() { new() }\n", "fn main() {\n    new()\n}\n"]);
        is_right(&["a\nb", "a\nb\n", "a\nb\nc"]);
        is_right(&["a\nb\n", "a\n", "a\nb\nc\n"]);
        let many: String = (0..100).map(|line| format!("{line}\n")).collect();
        let below = many.replace("\n90\n", "\nninety\n");
        let both = below.replace("\n5\n", "\n5\nmore\nand more\n");
        is_right(&[&many, &below, &both, &both.replace("ninety", "90!")]);
        // It's the same again in the end.
        let nothing = all(&["a\n", "b\n", "a\n"]).unwrap();
        assert_eq!(nothing.text.as_deref(), Some(""));
        // These don't follow each other.
        let (one, other) = (diff("a\nb\n", "a\nB\n"), diff("x\ny\n", "x\nY\n"));
        let texts = [one.text.unwrap(), other.text.unwrap()];
        assert_eq!(together(&[&texts[0], &texts[1]]), None);
        assert_eq!(together(&["@@ nonsense", ""]), None);
    }

    /// Random texts with lines that come more than once, and random changes.
    #[test]
    fn what_comes_out_leads_from_the_first_to_the_last() {
        let mut state = 7_u64;
        let mut below = |end: usize| {
            state = state
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            (state >> 33) as usize % end
        };
        let (mut put_together, mut is_same, mut given_up) = (0, 0, 0);
        for _ in 0..20_000 {
            let mut lines: Vec<String> = (0..below(40)).map(|_| below(12).to_string()).collect();
            let text = |lines: &[String], has_end: bool| {
                let text = lines.join("\n");
                if has_end && !text.is_empty() {
                    text + "\n"
                } else {
                    text
                }
            };
            let mut steps = vec![text(&lines, below(8) > 0)];
            for _ in 0..2 + below(3) {
                for _ in 0..1 + below(3) {
                    let at = below(lines.len() + 1);
                    match below(3) {
                        0 if at < lines.len() => drop(lines.remove(at)),
                        1 if at < lines.len() => lines[at] = format!("new {}", below(20)),
                        _ => lines.insert(at, below(12).to_string()),
                    }
                }
                steps.push(text(&lines, below(8) > 0));
            }
            steps.dedup();
            let each: Vec<&str> = steps.iter().map(String::as_str).collect();
            let (old, new) = (each[0], each[each.len() - 1]);
            if each.len() < 3 || old == new {
                continue;
            }
            let Some(found) = all(&each) else {
                given_up += 1;
                continue;
            };
            put_together += 1;
            assert_eq!(apply(old, found.text.as_deref().unwrap()), new, "{each:?}");
            // With so many lines that are the same, there's more than one way to say it.
            is_same += usize::from(found.added as usize == diff(old, new).added);
        }
        println!("{put_together} put together, {is_same} the same, {given_up} given up");
        assert!(given_up * 50 < put_together && is_same * 10 > put_together * 9);
    }

    fn apply(old: &str, change: &str) -> String {
        let old: Vec<&str> = old.split_inclusive('\n').collect();
        let (mut new, mut at) = (String::new(), 0);
        let mut lines = change.split_terminator('\n').peekable();
        while let Some(line) = lines.next() {
            if line.starts_with("@@ ") {
                let (start, _) = old_range(line).unwrap();
                new += &old[at..start].concat();
                at = start;
                continue;
            }
            let (sign, text) = line.split_at(1);
            let end = match lines.next_if(|line| line.starts_with('\\')) {
                Some(_) => "",
                None => "\n",
            };
            let text = format!("{text}{end}");
            if sign != "+" {
                assert_eq!(old[at], text);
                at += 1;
            }
            if sign != "-" {
                new += &text;
            }
        }
        new + &old[at..].concat()
    }
}
