//! Changes in a file, line by line.

use std::{borrow::Cow, ops::Range, time::Duration};

use sepulkit_highlight::{Language, Span, State};
use similar::{ChangeTag, TextDiff};

use crate::{rich::Rich, safe};

/// How many lines a piece has at most, so that it can be shown quickly.
const MOST_LINES: usize = 40;

/// No line of a piece starts after this many bytes.
const MOST_BYTES: usize = 4_000;

/// A piece has no more bytes than this of a line, so a longer one goes on in the next piece.
const LONG_LINE: usize = 2_000;

/// How many unchanged lines are shown around a change.
const CONTEXT: usize = 3;

/// If less than this part of two lines is the same, it's not worth marking what's different.
const LEAST_COMMON: f32 = 0.35;

/// If more than this part of two lines is the same, one of them has probably replaced the other.
const ALIKE: f32 = 0.5;

/// Finding out which lines have replaced each other isn't worth more comparisons than this.
const MOST_COMPARISONS: usize = 1_000;

/// After this long, the rest of two texts counts as completely different. Somebody waits for the
/// result, because it's a part of a question.
const PATIENCE: Duration = Duration::from_millis(300);

/// Some lines that follow each other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    /// What's in all of them, without marks and numbers.
    pub text: Rich,
    pub lines: Vec<Line>,
    /// Its first line started in the piece before.
    pub continues: bool,
}

impl Piece {
    /// How many digits there has to be room for, before the lines.
    pub fn digits(&self) -> usize {
        let numbers = self.lines.iter().filter_map(|line| line.old.max(line.new));
        let largest = numbers.max();
        largest.map_or(0, |number| number.to_string().len().max(3))
    }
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

/// Who has made a diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maker {
    /// Sepulkit's host, for a question about a new version of an extension.
    Host,
    Unknown,
}

/// The lines of a diff.
///
/// Sepulkit's host takes a lone carriage return for the end of a line, too. Then the next line follows
/// it at once, and for others, both are one. The heads say how many lines there are, so they tell
/// which it is. Somebody can write a file for which both fit, and then it depends on the maker.
pub fn lines(diff: &str, maker: Maker) -> Vec<&str> {
    let usual: Vec<&str> = diff.lines().collect();
    let has_return = usual.iter().any(|line| line.contains('\r'));
    if !has_return || maker == Maker::Unknown && is_complete(&usual) {
        return usual;
    }
    let more = usual.iter().flat_map(|line| line.split_inclusive('\r'));
    let more: Vec<&str> = more.collect();
    if is_complete(&more) { more } else { usual }
}

/// Whether each part has as many lines as its head says.
fn is_complete(lines: &[&str]) -> bool {
    let mut missing = Some((0, 0));
    for line in lines {
        let Some((old, new)) = missing else {
            return false;
        };
        let without = |old: Option<u32>, new: Option<u32>| Some((old?, new?));
        missing = match line.chars().next() {
            // Every line of a file has a sign before it, so this is always a head.
            Some('@') => sizes(line).filter(|_| (old, new) == (0, 0)),
            Some('\\') => missing,
            Some('+') => without(Some(old), new.checked_sub(1)),
            Some('-') => without(old.checked_sub(1), Some(new)),
            _ => without(old.checked_sub(1), new.checked_sub(1)),
        };
    }
    missing == Some((0, 0))
}

/// Reads what agents' tools say about a change. It has no names of files. Nothing in a line can
/// make it look like several ones.
pub fn read(diff: &str, maker: Maker, language: Option<Language>) -> Vec<Piece> {
    pieces(&raw(diff, maker), language)
}

/// The same for a single change, without the line that says that something is left out above it. Also
/// says whether that's so.
pub fn read_change(diff: &str, language: Option<Language>) -> (bool, Vec<Piece>) {
    let lines = raw(diff, Maker::Unknown);
    let has_gap = lines.first().is_some_and(|it| it.change == Change::Gap);
    (has_gap, pieces(&lines[has_gap.into()..], language))
}

fn raw(diff: &str, maker: Maker) -> Vec<Raw<'_>> {
    let mut lines = Vec::new();
    let (mut old, mut new) = (1, 1);
    for text in self::lines(diff, maker) {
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
            text: match rest.strip_suffix('\r') {
                Some(rest) => format!("{}{}", safe::code_line(rest), safe::RETURN).into(),
                None => safe::code_line(rest),
            },
        };
        match mark {
            '+' => {
                (line.change, line.old) = (Change::Added, None);
                new = new.saturating_add(1);
            }
            '-' => {
                (line.change, line.new) = (Change::Removed, None);
                old = old.saturating_add(1);
            }
            // It says that the file has no line end at its end.
            '\\' => continue,
            _ => (old, new) = (old.saturating_add(1), new.saturating_add(1)),
        }
        lines.push(line);
    }
    lines
}

/// Compares two texts. Nobody knows where they are in the file, so the lines have no numbers. Every
/// difference is visible, also if it's only in how a line ends.
pub fn between(old: &str, new: &str, language: Option<Language>) -> Vec<Piece> {
    let count = |what: &str| old.matches(what).count() + new.matches(what).count();
    let shows_return = !matches!(count("\r\n"), returns if returns == 0 || returns == count("\n"));
    // Both can start and end in the middle of a line. So if only one of them has a line end there,
    // this divides a line, or it puts two of them together.
    let starts_with_end = |text: &str| text.starts_with(['\n', '\r']);
    let shows_first_end = starts_with_end(old) != starts_with_end(new);
    let shows_end = old.ends_with('\n') != new.ends_with('\n');

    // For some programs, a lone carriage return ends a line. For others, it doesn't.
    let old: Vec<&str> = old.split_inclusive('\n').collect();
    let new: Vec<&str> = new.split_inclusive('\n').collect();
    let mut diff = TextDiff::configure();
    let diff = diff.timeout(PATIENCE).diff_slices(&old, &new);
    let mut lines = Vec::new();
    // Up to this one, all old lines are there.
    let mut done = 0;
    for group in diff.grouped_ops(CONTEXT) {
        let start = group.first().map_or(0, |op| op.old_range().start);
        if start > done {
            lines.push(Raw::gap());
        }
        done = group.last().map_or(0, |op| op.old_range().end);
        for change in group.iter().flat_map(|op| diff.iter_changes(op)) {
            let is_first = change.old_index() == Some(0) || change.new_index() == Some(0);
            let is_last = change.old_index().is_some_and(|it| it + 1 == old.len())
                || change.new_index().is_some_and(|it| it + 1 == new.len());
            let shows_end = shows_end && is_last
                || shows_first_end && is_first && { matches!(change.value(), "\n" | "\r\n") };
            lines.push(Raw {
                change: match change.tag() {
                    ChangeTag::Equal => Change::Same,
                    ChangeTag::Insert => Change::Added,
                    ChangeTag::Delete => Change::Removed,
                },
                old: None,
                new: None,
                text: shown_line(change.value(), shows_return, shows_end).into(),
            });
        }
    }
    if done < old.len() && !lines.is_empty() {
        lines.push(Raw::gap());
    }
    pieces(&lines, language)
}

fn shown_line(line: &str, shows_return: bool, shows_end: bool) -> String {
    let (text, end) = match line.strip_suffix('\n') {
        Some(text) if shows_end => (text, safe::LINE_END),
        Some(text) => (text, ""),
        None => (line, ""),
    };
    let text = match text.strip_suffix('\r') {
        // It's a part of the line end, as everywhere else in the two texts.
        Some(text) if !shows_return && line.ends_with('\n') => text,
        _ => text,
    };
    format!("{}{end}", safe::code_line(text))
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
    let [old, new] = numbers(line)?;
    Some((old.0, new.0))
}

/// How many lines the two parts have, from the same line.
fn sizes(line: &str) -> Option<(u32, u32)> {
    let [old, new] = numbers(line)?;
    Some((old.1, new.1))
}

/// The first line and the number of lines, for the old and the new part.
fn numbers(line: &str) -> Option<[(u32, u32); 2]> {
    let mut parts = line.split(' ').skip(1);
    let mut read = |sign| {
        let part = parts.next()?.strip_prefix(sign)?;
        let mut numbers = part.split(',').map(|number| number.parse().ok());
        // A single line needs no number.
        Some((numbers.next()??, numbers.next().unwrap_or(Some(1))?))
    };
    Some([read('-')?, read('+')?])
}

fn pieces(lines: &[Raw], language: Option<Language>) -> Vec<Piece> {
    // The old and the new text each have their own comments and strings.
    let (mut old, mut new) = (State::default(), State::default());
    let mut pieces = Vec::new();
    let mut open = Open::default();
    for (line, changed) in lines.iter().zip(changed_parts(lines)) {
        let mut start = 0;
        loop {
            let continues = start > 0;
            if continues || open.lines.len() == MOST_LINES || open.text.len() >= MOST_BYTES {
                pieces.extend(open.finish());
                open.continues = continues;
            }
            let end = line.text.floor_char_boundary(start + LONG_LINE);
            let state = match line.change {
                Change::Removed => &mut old,
                _ => &mut new,
            };
            open.add(line, start..end, &changed, language, state);
            match line.change {
                Change::Same => old = new,
                Change::Gap => (old, new) = Default::default(),
                Change::Added | Change::Removed => {}
            }
            start = end;
            if end == line.text.len() {
                break;
            }
        }
    }
    pieces.extend(open.finish());
    pieces
}

/// A piece that's being put together.
#[derive(Default)]
struct Open {
    text: String,
    spans: Vec<Span>,
    /// Their ranges are places in `text`, where tabs are tabs.
    lines: Vec<Line>,
    continues: bool,
}

impl Open {
    /// Adds a part of a line, which is usually all of it.
    fn add(
        &mut self,
        line: &Raw,
        part: Range<usize>,
        changed: &Range<usize>,
        language: Option<Language>,
        state: &mut State,
    ) {
        if !self.lines.is_empty() {
            self.text.push('\n');
        }
        let start = self.text.len();
        let text = &line.text[part.clone()];
        self.text.push_str(text);
        if let Some(language) = language {
            let first = self.spans.len();
            *state = language.line(text, *state, &mut self.spans);
            for span in &mut self.spans[first..] {
                span.range = start + span.range.start..start + span.range.end;
            }
        }
        let place = |at: usize| start + at.clamp(part.start, part.end) - part.start;
        self.lines.push(Line {
            change: line.change,
            old: line.old,
            new: line.new,
            range: start..self.text.len(),
            changed: place(changed.start)..place(changed.end),
        });
    }

    fn finish(&mut self) -> Option<Piece> {
        let Self {
            text,
            spans,
            mut lines,
            continues,
        } = std::mem::take(self);
        if lines.is_empty() {
            return None;
        }
        let text = Rich::code(&text, &spans);
        for line in &mut lines {
            line.range = text.shown(&line.range);
            line.changed = text.shown(&line.changed);
        }
        Some(Piece {
            text,
            lines,
            continues,
        })
    }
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
    let is_long = |line: &Raw| line.text.len() > LONG_LINE;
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
    use sepulkit_highlight::Kind;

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
        assert_eq!(show(&read(diff, Maker::Unknown, None)), expected);
        // A new file starts with its first line.
        assert_eq!(
            show(&read("@@ -0,0 +1,2 @@\n+a\n+b\n", Maker::Unknown, None)),
            ["_ 1 +a", "_ 2 +b"]
        );
        assert_eq!(show(&read("", Maker::Unknown, None)), [""; 0]);
    }

    #[test]
    fn a_line_cant_look_like_two() {
        let shown = show(&read(
            "@@ -0,0 +1 @@\n+a\r-b\u{202e}\r\n",
            Maker::Unknown,
            None,
        ));
        assert_eq!(shown, ["_ 1 +a␍⏎-b[U+202E]"]);
        // Somebody could write a file like this, so that it looks as if something was removed.
        let line = "a\r@@ -5 +5 @@\r-b\r+c";
        let shown = show(&read(
            &format!("@@ -0,0 +1 @@\n+{line}\n"),
            Maker::Unknown,
            None,
        ));
        assert_eq!(shown, ["_ 1 +a␍⏎@@ -5 +5 @@␍⏎-b␍⏎+c"]);
        // A backslash at the start of a line would mean that the rest is only about line ends.
        let shown = show(&read("@@ -0,0 +1 @@\n+a\r\\b\n", Maker::Unknown, None));
        assert_eq!(shown, ["_ 1 +a␍⏎\\b"]);
    }

    /// And two can't look like one. The library that Sepulkit's host uses ends a line at a lone
    /// carriage return, too, and then it puts no line feed after that.
    #[test]
    fn two_lines_cant_look_like_one() {
        let diff = |old: &str, new: &str| {
            let diff = TextDiff::from_lines(old, new);
            diff.unified_diff().context_radius(1).to_string()
        };
        let old = "a\nlet x = 1;\rb\r\nc\nd\ne\nf\r";
        let new = "a\nlet x = 2; //\rb\r\nc\nd\ne\nf";
        let changed = diff(old, new);
        assert!(changed.contains("-let x = 1;\r+let x = 2; //\r b\r\n"));
        assert_eq!(
            show(&read(&changed, Maker::Host, None)),
            [
                "1 1  a",
                "2 _ -let x = 1;␍ <1;>",
                "_ 2 +let x = 2; //␍ <2; //>",
                "3 3  b",
                "_ _ @@",
                "6 6  e",
                "7 _ -f␍ <␍>",
                "_ 7 +f",
            ]
        );

        // If nobody knows who made it, the numbers alone tell it. Here, they'd also fit if the
        // second head was a line of the file.
        let unknown = "@@ -1,3 +1,3 @@\n a\r b\r-c\n+d\n@@ -9 +8,0 @@\n-e\n";
        assert_eq!(
            show(&read(unknown, Maker::Unknown, None)),
            ["1 1  a␍", "2 2  b␍", "3 _ -c", "_ 3 +d", "_ _ @@", "9 _ -e"]
        );

        // Whatever is in there, each line keeps its sign.
        let parts = [
            "a",
            "+",
            "-",
            " ",
            "@@ -1 +1 @@",
            "\n",
            "\n",
            "\r",
            "\r\n",
            "\\",
        ];
        let mut random = crate::random::Random(7);
        for round in 0..6_000 {
            let mut text = |most: usize| -> Vec<&str> {
                let count = random.below(most);
                (0..count)
                    .map(|_| parts[random.below(parts.len())])
                    .collect()
            };
            // In a longer text, only a few places are different.
            let is_long = round % 2 == 1;
            let old = text(if is_long { 60 } else { 9 });
            let mut new = text(9);
            if is_long {
                let more = std::mem::replace(&mut new, old.clone());
                for part in more {
                    new.insert(random.below(new.len() + 1), part);
                }
            }
            let (old, new) = (old.concat(), new.concat());
            let expected = TextDiff::from_lines(&old, &new);
            let count = |tag| {
                let changes = expected.iter_all_changes();
                changes.filter(|change| change.tag() == tag).count()
            };
            let pieces = read(&diff(&old, &new), Maker::Host, None);
            let lines: Vec<Change> = pieces
                .iter()
                .flat_map(|piece| piece.lines.iter().map(|line| line.change))
                .collect();
            let shown = |change| lines.iter().filter(|it| **it == change).count();
            let counts = (count(ChangeTag::Insert), count(ChangeTag::Delete));
            assert_eq!(
                (shown(Change::Added), shown(Change::Removed)),
                counts,
                "{old:?} {new:?}"
            );
        }
    }

    /// Whoever only sees what's different after everything invisible has been replaced misses these.
    #[test]
    fn every_difference_is_visible() {
        for (old, new, expected) in [
            // For bash, the check has become a part of the comment.
            (
                "# verify\nverify || exit 1\n",
                "# verify\rverify || exit 1\n",
                vec![
                    "-# verify",
                    "-verify || exit 1",
                    "+# verify␍⏎verify || exit 1",
                ],
            ),
            ("a\u{2028}b", "a\nb", vec!["-a[U+2028]⏎b", "+a", "+b"]),
            ("a[U+202E]", "a\u{202e}", vec!["-a[U+202E]", "+a[U+202E]"]),
            // Without its end, the last line and the one after it become one.
            ("# a\n", "# a", vec!["-# a⏎", "+# a"]),
            ("a\nb", "a\nc\n", vec![" a", "-b", "+c⏎"]),
            // The same if nothing takes its place, or at the start.
            (": always\n", "", vec!["-: always⏎"]),
            (": always", "", vec!["-: always"]),
            ("\nverify", " verify", vec!["-⏎", "-verify", "+ verify"]),
            ("\nverify", "\nverified", vec![" ", "-verify", "+verified"]),
            // This only looks like a line end.
            ("a\n", "a⏎", vec!["-a⏎", "+a[U+23CE]"]),
            ("a\r\n", "a\n", vec!["-a␍⏎", "+a"]),
            ("a\r\nb\r\n", "a\r\nc\r\n", vec![" a", "-b", "+c"]),
            ("a", "a", vec![]),
        ] {
            let pieces = between(old, new, None);
            let lines = pieces.iter().flat_map(|piece| {
                let text = piece.text.text();
                let lines = piece.lines.iter();
                lines.map(|line| format!("{}{}", line.change.sign(), &text[line.range.clone()]))
            });
            assert_eq!(lines.collect::<Vec<_>>(), expected, "{old:?} {new:?}");
        }
    }

    #[test]
    fn numbers_cant_overflow() {
        let shown = show(&read(
            "@@ -4294967295 +4294967295 @@\n a\n b\n-c\n+d\n",
            Maker::Unknown,
            None,
        ));
        let last = u32::MAX;
        assert_eq!(shown[2], format!("{last} {last}  b"));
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
        assert_eq!(show(&read(diff, Maker::Unknown, None)), expected);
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
            // Something is left out here, too.
            "_ _ @@",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn very_different_texts_dont_take_long() {
        // The same lines again and again in any order are the hardest to compare. All of it would
        // take long, and it would even need more stack than a thread has.
        const LINES: usize = 300_000;
        let mut number = 0x9E37_79B9_7F4A_7C15_u64;
        let mut line = || {
            number ^= number << 13;
            number ^= number >> 7;
            number ^= number << 17;
            format!("{}\n", number % 1_000)
        };
        let old: String = (0..LINES).map(|_| line()).collect();
        let new: String = (0..LINES).map(|_| line()).collect();
        let start = std::time::Instant::now();
        let pieces = between(&old, &new, None);
        let time = start.elapsed();
        assert!(time < Duration::from_secs(20), "{time:?}");
        let count = |changes: [Change; 2]| {
            let lines = pieces.iter().flat_map(|piece| &piece.lines);
            lines.filter(|line| changes.contains(&line.change)).count()
        };
        assert_eq!(count([Change::Removed, Change::Same]), LINES);
        assert_eq!(count([Change::Added, Change::Same]), LINES);
    }

    #[test]
    fn long_diffs_and_lines_have_several_pieces() {
        let sizes = |diff: &str| -> Vec<usize> {
            let pieces = read(diff, Maker::Unknown, None);
            pieces.iter().map(|piece| piece.lines.len()).collect()
        };
        assert_eq!(sizes(&"+x\n".repeat(100)), [40, 40, 20]);
        assert_eq!(
            sizes(&format!("+{}\n", "x".repeat(1_500)).repeat(5)),
            [3, 2]
        );

        let start = "ü".repeat(1_200);
        let old = format!("a\n{start} one {start}\nb");
        let pieces = between(&old, &old.replace("one", "two"), None);
        let lines: Vec<&Line> = pieces.iter().flat_map(|piece| &piece.lines).collect();
        let changes: Vec<Change> = lines.iter().map(|line| line.change).collect();
        let (removed, added) = ([Change::Removed; 3], [Change::Added; 3]);
        let expected = [&[Change::Same], &removed[..], &added[..], &[Change::Same]].concat();
        assert_eq!(changes, expected);
        let continues: Vec<bool> = pieces.iter().map(|piece| piece.continues).collect();
        assert_eq!(continues, [false, true, true, true, true]);
        // Every letter is there, and the word that's different is still marked.
        let count = |piece: &Piece| piece.text.text().matches('ü').count();
        assert_eq!(pieces.iter().map(count).sum::<usize>(), 4 * 1_200);
        let changed = |change: Change| -> String {
            let lines = pieces.iter().flat_map(|piece| {
                let lines = piece.lines.iter().filter(move |line| line.change == change);
                lines.map(|line| &piece.text.text()[line.changed.clone()])
            });
            lines.collect()
        };
        assert_eq!(changed(Change::Removed), "one");
        assert_eq!(changed(Change::Added), "two");
    }

    #[test]
    fn old_and_new_code_have_their_own_colours() {
        let diff = "-/* old\n+let a;\n-still old */\n+let b;\n";
        let pieces = read(diff, Maker::Unknown, Some(Language::Rust));
        let kind = |line: usize| {
            let start = pieces[0].lines[line].range.start;
            pieces[0].text.style_at(start).kind
        };
        assert_eq!(kind(1), Some(Kind::Keyword));
        assert_eq!(kind(2), Some(Kind::Comment));
        assert_eq!(kind(3), Some(Kind::Keyword));
    }
}
