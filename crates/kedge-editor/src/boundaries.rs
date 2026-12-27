//! Where characters and words end.
//!
//! What a reader takes for one character can consist of many: a letter with its accents, or a
//! family as an emoji. The cursor never stops inside of one.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::text::CHIP;

/// The end of the character after a position.
pub fn next_character(text: &str, position: usize) -> usize {
    let rest = &text[position..];
    // Accents after a chip don't belong to it.
    if rest.starts_with(CHIP) {
        return position + CHIP.len_utf8();
    }
    position + rest.graphemes(true).next().map_or(0, str::len)
}

/// The start of the character before a position.
pub fn previous_character(text: &str, position: usize) -> usize {
    let before = &text[..position];
    let Some(last) = before.graphemes(true).next_back() else {
        return position;
    };
    let start = position - last.len();
    // The accents after a chip count as a character of their own.
    match last.rfind(CHIP) {
        Some(0) if last.len() > CHIP.len_utf8() => start + CHIP.len_utf8(),
        _ => start,
    }
}

/// Moves a position that may be inside of a character to its start.
pub fn floor_character(text: &str, position: usize) -> usize {
    let mut position = position.min(text.len());
    while !text.is_char_boundary(position) {
        position -= 1;
    }
    let line = text[..position].rfind('\n').map_or(0, |at| at + 1);
    let mut start = previous_character(text, position).max(line);
    // Whether characters belong together also depends on what follows them.
    while start < position {
        let next = next_character(text, start);
        if next > position {
            return start;
        }
        start = next;
    }
    position
}

/// Moves a position that may be inside of a character to its end.
pub fn ceil_character(text: &str, position: usize) -> usize {
    let start = floor_character(text, position);
    if start == position {
        position
    } else {
        next_character(text, start)
    }
}

/// Where Backspace deletes from.
///
/// An emoji goes as a whole. Of a letter with accents, only the last accent goes, because each of
/// them was typed by itself.
pub fn backspace(text: &str, position: usize) -> usize {
    let start = previous_character(text, position);
    let character = &text[start..position];
    let is_emoji = character.chars().any(|c| {
        matches!(c, '\u{200d}' | '\u{fe0f}' | '\u{20e3}' | '\u{1f000}'..='\u{1faff}' | '\u{e0020}'..='\u{e007f}')
    });
    match character.chars().next_back() {
        Some(last) if !is_emoji && character != "\r\n" => position - last.len_utf8(),
        _ => start,
    }
}

/// Where Ctrl+Right goes: to the start of the next word, or to the end of the line.
pub fn next_word(text: &str, position: usize) -> usize {
    let mut at = Cursor { text, at: position };
    let Some(first) = at.kind_after() else {
        return position;
    };
    if first == Kind::LineEnd {
        return next_character(text, position);
    }
    if first != Kind::Space {
        at.skip_word_after(first);
    }
    while at.kind_after() == Some(Kind::Space) {
        at.forward();
    }
    at.at
}

/// Where Ctrl+Left goes: to the start of this word or the one before it, or to the line before.
pub fn previous_word(text: &str, position: usize) -> usize {
    let mut at = Cursor { text, at: position };
    if at.kind_before() == Some(Kind::LineEnd) {
        return previous_character(text, position);
    }
    while at.kind_before() == Some(Kind::Space) {
        at.back();
    }
    if let Some(kind) = at.kind_before().filter(|kind| *kind != Kind::LineEnd) {
        at.skip_word_before(kind);
    }
    at.at
}

/// What a double click selects.
pub fn word_at(text: &str, position: usize) -> Range<usize> {
    let mut start = Cursor { text, at: position };
    let mut end = Cursor { text, at: position };
    let after = end.kind_after().filter(|kind| *kind != Kind::LineEnd);
    let before = start.kind_before().filter(|kind| *kind != Kind::LineEnd);
    let kind = match (before, after) {
        // Next to a word, a click means the word and not the space.
        (Some(before), Some(Kind::Space)) => before,
        (_, Some(after)) => after,
        (Some(before), None) => before,
        (None, None) => return position..position,
    };
    // Each chip is a word of its own.
    if before == Some(kind) && !(kind == Kind::Chip && after == before) {
        start.skip_word_before(kind);
    }
    if after == Some(kind) {
        end.skip_word_after(kind);
    }
    start.at..end.at
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    LineEnd,
    Space,
    Chip,
    Word,
    /// Chinese and Japanese have no spaces, but where the script changes there's often a new word.
    Han,
    Hiragana,
    Katakana,
    Other,
}

impl Kind {
    fn of(character: &str) -> Self {
        let Some(first) = character.chars().next() else {
            return Self::Other;
        };
        match first {
            '\n' => Self::LineEnd,
            CHIP => Self::Chip,
            '\u{3041}'..='\u{309f}' => Self::Hiragana,
            '\u{30a0}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9f}' => {
                Self::Katakana
            }
            '\u{3005}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{20000}'..='\u{3ffff}' => Self::Han,
            _ if first.is_whitespace() => Self::Space,
            _ if first.is_alphanumeric() || first == '_' => Self::Word,
            _ => Self::Other,
        }
    }
}

struct Cursor<'a> {
    text: &'a str,
    at: usize,
}

impl Cursor<'_> {
    fn kind_after(&self) -> Option<Kind> {
        self.kind_of(self.at, next_character(self.text, self.at))
    }

    fn kind_before(&self) -> Option<Kind> {
        self.kind_of(previous_character(self.text, self.at), self.at)
    }

    fn kind_of(&self, start: usize, end: usize) -> Option<Kind> {
        let character = &self.text[start..end];
        // `don't` is one word.
        if matches!(character, "'" | "’") {
            let is_word = |character: &str| Kind::of(character) == Kind::Word;
            let before = &self.text[previous_character(self.text, start)..start];
            let after = &self.text[end..next_character(self.text, end)];
            if is_word(before) && is_word(after) {
                return Some(Kind::Word);
            }
        }
        (start < end).then(|| Kind::of(character))
    }

    fn skip_word_after(&mut self, kind: Kind) {
        self.forward();
        while kind != Kind::Chip && self.kind_after() == Some(kind) {
            self.forward();
        }
    }

    fn skip_word_before(&mut self, kind: Kind) {
        self.back();
        while kind != Kind::Chip && self.kind_before() == Some(kind) {
            self.back();
        }
    }

    fn forward(&mut self) {
        self.at = next_character(self.text, self.at);
    }

    fn back(&mut self) {
        self.at = previous_character(self.text, self.at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Random;

    /// Marks every place where the cursor stops.
    fn stops(text: &str, step: impl Fn(&str, usize) -> usize, from: usize) -> String {
        let mut stops = Vec::new();
        let mut position = from;
        loop {
            let next = step(text, position);
            if next == position {
                break;
            }
            stops.push(next);
            position = next;
        }
        stops.sort_unstable();
        let mut marked = text.to_owned();
        for stop in stops.into_iter().rev() {
            marked.insert(stop, '|');
        }
        marked
    }

    #[test]
    fn a_character_can_consist_of_many() {
        let text = "e\u{301}👨‍👩‍👧‍👦🇳🇱🇺🇦❤️नि한";
        let expected = "|e\u{301}|👨‍👩‍👧‍👦|🇳🇱|🇺🇦|❤️|नि|한|";
        assert_eq!(stops(text, next_character, 0), &expected[1..]);
        assert_eq!(
            stops(text, previous_character, text.len()),
            &expected[..expected.len() - 1]
        );
    }

    #[test]
    fn an_accent_after_a_chip_is_a_character_of_its_own() {
        let text = "a\u{fffc}\u{301}b";
        assert_eq!(stops(text, next_character, 0), "a|\u{fffc}|\u{301}|b|");
        assert_eq!(
            stops(text, previous_character, text.len()),
            "|a|\u{fffc}|\u{301}|b"
        );
    }

    #[test]
    fn a_position_inside_of_a_character_moves_to_its_start() {
        let text = "a\n👨‍👩‍👧b";
        let family = 2..text.len() - 1;
        for position in family.clone() {
            assert_eq!(floor_character(text, position), family.start);
        }
        assert_eq!(ceil_character(text, family.start), family.start);
        assert_eq!(ceil_character(text, family.start + 4), family.end);
        assert_eq!(floor_character(text, family.end), family.end);
        assert_eq!(floor_character(text, 100), text.len());
    }

    #[test]
    fn backspace_takes_one_accent_but_a_whole_emoji() {
        for (text, left) in [
            ("ab", "a"),
            ("e\u{301}", "e"),
            ("नि", "न"),
            ("a👨‍👩‍👧‍👦", "a"),
            ("👍🏽", ""),
            ("1️⃣", ""),
            ("🇳🇱🇺🇦", "🇳🇱"),
            ("a\n", "a"),
            ("", ""),
        ] {
            assert_eq!(&text[..backspace(text, text.len())], left, "{text}");
        }
    }

    #[test]
    fn words_end_where_people_expect_it() {
        for (text, forward, back) in [
            (
                "Fix src/main.rs,  please.",
                "Fix |src|/|main|.|rs|,  |please|.|",
                "|Fix |src|/|main|.|rs|,  |please|.",
            ),
            (
                "don't 'quote' it",
                "don't |'|quote|' |it|",
                "|don't |'|quote|' |it",
            ),
            ("one\n  two", "one|\n|  |two|", "|one|\n|  |two"),
            ("日本語を話す", "日本語|を|話|す|", "|日本語|を|話|す"),
            (
                "a\u{fffc}\u{fffc} b",
                "a|\u{fffc}|\u{fffc} |b|",
                "|a|\u{fffc}|\u{fffc} |b",
            ),
            ("snake_case élan", "snake_case |élan|", "|snake_case |élan"),
        ] {
            assert_eq!(stops(text, next_word, 0), forward);
            assert_eq!(stops(text, previous_word, text.len()), back);
        }
    }

    #[test]
    fn a_double_click_selects_the_word_under_it() {
        let text = "See don't_do(it)  now";
        for (position, word) in [
            (0, "See"),
            (3, "See"),
            (5, "don't_do"),
            (7, "don't_do"),
            (12, "("),
            (13, "it"),
            (15, ")"),
            (17, "  "),
            (18, "now"),
            (21, "now"),
        ] {
            assert_eq!(&text[word_at(text, position)], word, "{position}");
        }
        assert_eq!(word_at("a\n\nb", 2), 2..2);
        assert_eq!(word_at("a\u{fffc}b", 1), 1..4);
        assert_eq!(word_at("\u{fffc}", 3), 0..3);
    }

    #[test]
    fn every_step_ends_and_never_lands_inside_of_a_character() {
        let mut random = Random::new(2);
        for _ in 0..500 {
            let text = random.text(30);
            for step in [next_character, next_word] {
                assert!(stops(&text, step, 0).len() > text.len() || text.is_empty());
            }
            for step in [previous_character, previous_word, backspace] {
                assert!(stops(&text, step, text.len()).len() > text.len() || text.is_empty());
            }
            for (position, _) in text.char_indices() {
                let floor = floor_character(&text, position);
                assert!(floor <= position);
                assert_eq!(floor_character(&text, floor), floor);
                let word = word_at(&text, floor);
                assert!(word.start <= floor && floor <= word.end);
            }
        }
    }
}
