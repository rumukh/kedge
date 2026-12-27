//! Changes in a file, line by line.

use std::{borrow::Cow, ops::Range};

use kedge_highlight::{Language, Span, State};
use similar::{ChangeTag, TextDiff};

use crate::{rich::Rich, safe};

/// How many lines a piece has at most, so that it can be shown quickly.
const MOST_LINES: usize = 40;

/// More of a line than this isn't shown, in bytes.
const LONGEST_LINE: usize = 2_000;

/// How many unchanged lines are shown around a change.
const CONTEXT: usize = 3;

/// If less than this part of two lines is the same, it's not worth marking what's different.
const LEAST_COMMON: f32 = 0.35;

/// If more than this part of two lines is the same, one of them has probably replaced the other.
const ALIKE: f32 = 0.5;

/// Finding out which lines have replaced each other isn't worth more comparisons than this.
const MOST_COMPARISONS: usize = 1_000;

/// Some lines that follow each other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    /// What's in all of them, without marks and numbers.
    pub text: Rich,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub change: Change,
    /// Its number in the old and in the new file, if that's known.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// Where it is in the text of the piece.
    pub range: Range<usize>,
    /// What's different from the line that it replaces or that replaces it.
    pub changed: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    Same,
    Added,
    Removed,
    /// Between two places in the file. Its text is empty.
    Gap,
}

impl Change {
    /// What stands for it in the text of a diff.
    pub fn sign(self) -> &'static str {
        match self {
            Self::Same => " ",
            Self::Added => "+",
            Self::Removed => "-",
            Self::Gap => "@@",
        }
    }
}

/// A line before it's shown.
struct Raw<'a> {
    change: Change,
    old: Option<u32>,
    new: Option<u32>,
    text: Cow<'a, str>,
}

/// Reads what agents' tools say about a change. It has no names of files. Nothing in a line can
/// make it look like several ones.
pub fn read(diff: &str, language: Option<Language>) -> Vec<Piece> {
    let mut lines = Vec::new();
    let (mut old, mut new) = (1, 1);
    for text in diff.lines() {
        let (mark, rest) = match text.chars().next() {
            Some(mark @ ('+' | '-' | ' ' | '\\')) => (mark, &text[1..]),
            Some('@') => {
                if let Some(places) = places(text) {
                    // Above the first change, that's only worth a line if something's left out.
                    if !lines.is_empty() || places != (1, 1) && places != (0, 1) {
                        lines.push(Raw::gap());
                    }
                    (old, new) = places;
                }
                continue;
            }
            // Some tools leave out the space of empty lines.
            _ => (' ', text),
        };
        let mut line = Raw {
            change: Change::Same,
            old: Some(old),
            new: Some(new),
            text: safe::code_line(rest),
        };
        match mark {
            '+' => {
                (line.change, line.old) = (Change::Added, None);
                new += 1;
            }
            '-' => {
                (line.change, line.new) = (Change::Removed, None);
                old += 1;
            }
            // It says that the file has no line end at its end.
            '\\' => continue,
            _ => {
                old += 1;
                new += 1;
            }
        }
        lines.push(line);
    }
    pieces(&lines, language)
}

/// Compares two texts. Nobody knows where they are in the file, so the lines have no numbers.
pub fn between(old: &str, new: &str, language: Option<Language>) -> Vec<Piece> {
    let diff = TextDiff::from_lines(old, new);
    let mut lines = Vec::new();
    for (index, group) in diff.grouped_ops(CONTEXT).iter().enumerate() {
        if index > 0 {
            lines.push(Raw::gap());
        }
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            lines.push(Raw {
                change: match change.tag() {
                    ChangeTag::Equal => Change::Same,
                    ChangeTag::Insert => Change::Added,
                    ChangeTag::Delete => Change::Removed,
                },
                old: None,
                new: None,
                text: change.value().trim_end_matches(['\n', '\r']).into(),
            });
        }
    }
    pieces(&lines, language)
}

impl Raw<'_> {
    fn gap() -> Self {
        Raw {
            change: Change::Gap,
            old: None,
            new: None,
            text: "".into(),
        }
    }
}

/// The first line of the old and the new part, from a line such as `@@ -10,5 +10,6 @@`.
fn places(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split(' ').skip(1);
    let mut place = |sign| {
        let part = parts.next()?.strip_prefix(sign)?;
        part.split(',').next()?.parse().ok()
    };
    Some((place('-')?, place('+')?))
}

fn pieces(lines: &[Raw], language: Option<Language>) -> Vec<Piece> {
    let changed = changed_parts(lines);
    // The old and the new text each have their own comments and strings.
    let (mut old, mut new) = (State::default(), State::default());
    let mut pieces = Vec::new();
    let parts = lines.chunks(MOST_LINES).zip(changed.chunks(MOST_LINES));
    for (lines, changed) in parts {
        let mut text = String::new();
        let mut spans: Vec<Span> = Vec::new();
        let mut places = Vec::new();
        for (line, changed) in lines.iter().zip(changed) {
            if !places.is_empty() {
                text.push('\n');
            }
            let start = text.len();
            let shown = &line.text[..line.text.floor_char_boundary(LONGEST_LINE)];
            text.push_str(shown);
            if shown.len() < line.text.len() {
                let rest = line.text.len() - shown.len();
                text.push_str(&format!(" [{rest} more bytes in this line]"));
            }
            let first = spans.len();
            if let Some(language) = language {
                let state = match line.change {
                    Change::Removed => &mut old,
                    _ => &mut new,
                };
                *state = language.line(shown, *state, &mut spans);
                match line.change {
                    Change::Same => old = new,
                    Change::Gap => (old, new) = Default::default(),
                    Change::Added | Change::Removed => {}
                }
            }
            for span in &mut spans[first..] {
                span.range = start + span.range.start..start + span.range.end;
            }
            let part = |at: usize| start + at.min(shown.len());
            places.push((start..text.len(), part(changed.start)..part(changed.end)));
        }
        let text = Rich::code(&text, &spans);
        let lines = lines
            .iter()
            .zip(places)
            .map(|(line, (range, changed))| Line {
                change: line.change,
                old: line.old,
                new: line.new,
                range: text.shown(&range),
                changed: text.shown(&changed),
            });
        pieces.push(Piece {
            lines: lines.collect(),
            text,
        });
    }
    pieces
}

/// For each line, the part that's different in the line that belongs to it.
fn changed_parts(lines: &[Raw]) -> Vec<Range<usize>> {
    let mut changed = vec![0..0; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let count = |from: usize, change: Change| {
            let same = lines[from..]
                .iter()
                .take_while(|line| line.change == change);
            same.count()
        };
        let removed = count(at, Change::Removed);
        let added = count(at + removed, Change::Added);
        let (old, rest) = lines[at..].split_at(removed);
        for (one, other) in pairs(old, &rest[..added]) {
            let (common, old, new) = difference(&old[one].text, &rest[other].text);
            if common >= LEAST_COMMON {
                changed[at + one] = old;
                changed[at + removed + other] = new;
            }
        }
        at += (removed + added).max(1);
    }
    changed
}

/// Which lines have replaced each other.
fn pairs(old: &[Raw], new: &[Raw]) -> Vec<(usize, usize)> {
    if old.len() == new.len() {
        return (0..old.len()).map(|index| (index, index)).collect();
    }
    if old.len() * new.len() > MOST_COMPARISONS {
        return Vec::new();
    }
    let is_long = |line: &Raw| line.text.len() > LONGEST_LINE;
    let mut pairs = Vec::new();
    let mut rest = 0..new.len();
    for (index, line) in old.iter().enumerate().filter(|(_, line)| !is_long(line)) {
        let others = rest.clone().filter(|other| !is_long(&new[*other]));
        let others = others.map(|other| (difference(&line.text, &new[other].text).0, other));
        let best = others.max_by(|(a, one), (b, other)| a.total_cmp(b).then(other.cmp(one)));
        if let Some((_, other)) = best.filter(|(common, _)| *common >= ALIKE) {
            pairs.push((index, other));
            rest.start = other + 1;
        }
    }
    pairs
}

/// What's between the same start and the same end of two lines, in whole words. The number says
/// how much they have in common, from 0 to 1.
fn difference(old: &str, new: &str) -> (f32, Range<usize>, Range<usize>) {
    let both = old.chars().zip(new.chars());
    let same = both.take_while(|(a, b)| a == b);
    let mut start: usize = same.map(|(char, _)| char.len_utf8()).sum();
    if splits_word(old, start) || splits_word(new, start) {
        start = old[..start].trim_end_matches(is_word).len();
    }

    let (a, b) = (&old[start..], &new[start..]);
    let both = a.chars().rev().zip(b.chars().rev());
    let same = both.take_while(|(a, b)| a == b);
    let mut end: usize = same.map(|(char, _)| char.len_utf8()).sum();
    if splits_word(a, a.len() - end) || splits_word(b, b.len() - end) {
        end = a[a.len() - end..].trim_start_matches(is_word).len();
    }

    // Lines aren't alike only because they start with the same spaces.
    let indent = old[..start].len() - old[..start].trim_start().len();
    let shortest = old.len().min(new.len()) - indent;
    let common = (start + end - indent) as f32 / shortest.max(1) as f32;
    (common, start..old.len() - end, start..new.len() - end)
}

fn is_word(char: char) -> bool {
    char.is_alphanumeric() || char == '_'
}

fn splits_word(text: &str, at: usize) -> bool {
    text[..at].ends_with(is_word) && text[at..].starts_with(is_word)
}

#[cfg(test)]
mod tests {
    use kedge_highlight::Kind;

    use super::*;

    fn show(pieces: &[Piece]) -> Vec<String> {
        let lines = pieces.iter().flat_map(|piece| {
            piece.lines.iter().map(|line| {
                let text = piece.text.text();
                let changed = match line.changed.is_empty() {
                    true => String::new(),
                    false => format!(" <{}>", &text[line.changed.clone()]),
                };
                let number = |it: Option<u32>| it.map_or("_".into(), |it| it.to_string());
                let (old, new) = (number(line.old), number(line.new));
                let (sign, text) = (line.change.sign(), &text[line.range.clone()]);
                format!("{old} {new} {sign}{text}{changed}")
            })
        });
        lines.collect()
    }

    #[test]
    fn lines_get_their_numbers() {
        let diff = "@@ -10,4 +10,5 @@\n a\n-let b = 1;\n+let b = 2;\n+\tc\n\n@@ -30 +31 @@\n-x\n\\ No \
                    newline at end of file\n+y\n";
        let expected = [
            "_ _ @@",
            "10 10  a",
            "11 _ -let b = 1; <1>",
            "_ 11 +let b = 2; <2>",
            "_ 12 +    c",
            "12 13  ",
            "_ _ @@",
            "30 _ -x",
            "_ 31 +y",
        ];
        assert_eq!(show(&read(diff, None)), expected);
        // A new file starts with its first line.
        assert_eq!(
            show(&read("@@ -0,0 +1,2 @@\n+a\n+b\n", None)),
            ["_ 1 +a", "_ 2 +b"]
        );
        assert_eq!(show(&read("", None)), [""; 0]);
    }

    #[test]
    fn a_line_cant_look_like_two() {
        let shown = show(&read("@@ -1 +1 @@\n+a\r-b\u{202e}\r\n", None));
        assert_eq!(shown, ["_ 1 +a⏎-b[U+202E]"]);
    }

    #[test]
    fn changed_words_are_marked() {
        for (old, new, expected) in [
            ("let a = foo(1);", "let a = food(1);", Some(("foo", "food"))),
            ("let a = foo(1);", "let a = foo(1, 2);", Some(("", ", 2"))),
            ("return a", "return b", Some(("a", "b"))),
            ("    if a {", "    if a && b {", Some(("", "&& b "))),
            ("ein Müller", "ein Möller", Some(("Müller", "Möller"))),
            ("one", "two", None),
            ("completely different here", "nothing alike", None),
        ] {
            let (common, a, b) = difference(old, new);
            let found = (common >= LEAST_COMMON).then(|| (&old[a], &new[b]));
            assert_eq!(found, expected, "{old:?} {new:?}");
        }
    }

    #[test]
    fn a_line_finds_the_one_that_replaced_it() {
        let diff = "@@ -1,2 +1,3 @@\n-        let limit = 60;\n-        keep(now < limit);\n\
                    +        let oldest = 60;\n+        note(limit);\n+        keep(now <= limit);\n";
        let expected = [
            "1 _ -        let limit = 60; <limit>",
            "2 _ -        keep(now < limit);",
            "_ 1 +        let oldest = 60; <oldest>",
            "_ 2 +        note(limit);",
            "_ 3 +        keep(now <= limit); <=>",
        ];
        assert_eq!(show(&read(diff, None)), expected);
    }

    #[test]
    fn two_texts_can_be_compared() {
        let old: String = (0..30).map(|line| format!("line {line}\n")).collect();
        let new = old
            .replace("line 3\n", "line three\n")
            .replace("line 25\n", "");
        let shown = show(&between(&old, &new, None));
        let expected = [
            "_ _  line 0",
            "_ _  line 1",
            "_ _  line 2",
            "_ _ -line 3 <3>",
            "_ _ +line three <three>",
            "_ _  line 4",
            "_ _  line 5",
            "_ _  line 6",
            "_ _ @@",
            "_ _  line 22",
            "_ _  line 23",
            "_ _  line 24",
            "_ _ -line 25",
            "_ _  line 26",
            "_ _  line 27",
            "_ _  line 28",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn long_diffs_and_lines_are_cut() {
        let diff = "@@ -0,0 +1,100 @@\n".to_owned() + &"+x\n".repeat(100);
        let sizes: Vec<usize> = read(&diff, None).iter().map(|it| it.lines.len()).collect();
        assert_eq!(sizes, [40, 40, 20]);
        let long = format!("+{}\n", "ü".repeat(3_000));
        let pieces = read(&long, None);
        assert!(
            pieces[0]
                .text
                .text()
                .ends_with("ü [4000 more bytes in this line]")
        );
    }

    #[test]
    fn old_and_new_code_have_their_own_colours() {
        let diff = "-/* old\n+let a;\n-still old */\n+let b;\n";
        let pieces = read(diff, Some(Language::Rust));
        let kind = |line: usize| {
            let start = pieces[0].lines[line].range.start;
            pieces[0].text.style_at(start).kind
        };
        assert_eq!(kind(1), Some(Kind::Keyword));
        assert_eq!(kind(2), Some(Kind::Comment));
        assert_eq!(kind(3), Some(Kind::Keyword));
    }
}
