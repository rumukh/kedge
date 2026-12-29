//! The text, and where its lines start.

use std::ops::Range;

/// Stands for a chip. Nothing else in the text has it, see [`clean`](crate::clean::clean).
pub const CHIP: char = '\u{fffc}';

/// Positions are bytes and always lie between two characters. Lines end with `\n` and nothing else.
#[derive(Clone, Debug)]
pub struct Text {
    content: String,
    /// The first line starts at 0, and there is always one.
    lines: Vec<Start>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Start {
    byte: usize,
    /// Windows counts in UTF-16.
    utf16: usize,
}

/// Which lines an edit has replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineChange {
    pub first: usize,
    pub old: usize,
    pub new: usize,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            content: String::new(),
            lines: vec![Start::default()],
        }
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        &self.content
    }

    pub fn len(&self) -> usize {
        self.content.len()
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// The line that a position is in. The one before a line end is still in the line.
    pub fn line_at(&self, position: usize) -> usize {
        self.lines.partition_point(|start| start.byte <= position) - 1
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.lines[line].byte
    }

    /// Without the line end.
    pub fn line_range(&self, line: usize) -> Range<usize> {
        let end = match self.lines.get(line + 1) {
            Some(next) => next.byte - 1,
            None => self.content.len(),
        };
        self.lines[line].byte..end
    }

    /// Without the line end.
    pub fn line(&self, line: usize) -> &str {
        &self.content[self.line_range(line)]
    }

    pub fn replace(&mut self, range: Range<usize>, new: &str) -> LineChange {
        let (first, last) = (self.line_at(range.start), self.line_at(range.end));
        let start = Start {
            byte: range.start,
            utf16: self.utf16_at(range.start),
        };
        let removed_utf16 = self.utf16_at(range.end) - start.utf16;

        let mut at = start;
        let mut inserted = Vec::new();
        for piece in new.split_inclusive('\n') {
            at.byte += piece.len();
            at.utf16 += utf16_len(piece);
            if piece.ends_with('\n') {
                inserted.push(at);
            }
        }
        let new_utf16 = at.utf16 - start.utf16;

        for line in &mut self.lines[last + 1..] {
            line.byte = line.byte - range.len() + new.len();
            line.utf16 = line.utf16 - removed_utf16 + new_utf16;
        }
        let change = LineChange {
            first,
            old: last - first + 1,
            new: inserted.len() + 1,
        };
        self.lines.splice(first + 1..last + 1, inserted);
        self.content.replace_range(range, new);
        change
    }

    pub fn utf16_at(&self, position: usize) -> usize {
        let start = self.lines[self.line_at(position)];
        start.utf16 + utf16_len(&self.content[start.byte..position])
    }

    /// The position of a UTF-16 offset. If that's inside of a character, the one before it.
    pub fn at_utf16(&self, offset: usize) -> usize {
        let line = self.lines.partition_point(|start| start.utf16 <= offset) - 1;
        let start = self.lines[line];
        let mut left = offset - start.utf16;
        for (at, character) in self.content[start.byte..].char_indices() {
            if left < character.len_utf16() {
                return start.byte + at;
            }
            left -= character.len_utf16();
        }
        self.content.len()
    }
}

fn utf16_len(text: &str) -> usize {
    // Much faster than decoding: every character counts once, and those with four bytes twice.
    let bytes = text.as_bytes().iter();
    bytes
        .map(|&byte| usize::from(byte & 0xc0 != 0x80) + usize::from(byte >= 0xf0))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Random;

    fn text(content: &str) -> Text {
        let mut text = Text::default();
        text.replace(0..0, content);
        text
    }

    #[test]
    fn lines_follow_every_edit() {
        let mut random = Random::new(1);
        let mut text = Text::default();
        let mut expected = String::new();
        for _ in 0..3_000 {
            let range = random.range_in(&expected);
            let new = random.text(8);
            let before = expected[..range.start].matches('\n').count();
            let old = expected[range.clone()].matches('\n').count() + 1;

            let change = text.replace(range.clone(), &new);
            expected.replace_range(range, &new);

            assert_eq!(text.as_str(), expected);
            let lines: Vec<&str> = (0..text.line_count()).map(|line| text.line(line)).collect();
            assert_eq!(lines, expected.split('\n').collect::<Vec<_>>());
            let new = new.matches('\n').count() + 1;
            assert_eq!(
                (change.first, change.old, change.new),
                (before, old, new),
                "{expected:?}"
            );
            for (position, _) in expected.char_indices() {
                let utf16 = expected[..position].encode_utf16().count();
                assert_eq!(text.utf16_at(position), utf16);
                assert_eq!(text.at_utf16(utf16), position);
                assert_eq!(
                    text.line_at(position),
                    expected[..position].matches('\n').count()
                );
            }
        }
    }

    #[test]
    fn an_offset_inside_of_a_character_belongs_to_its_start() {
        let text = text("a😀b");
        assert_eq!(text.at_utf16(2), 1);
        assert_eq!(text.at_utf16(3), 5);
        assert_eq!(text.at_utf16(100), text.len());
    }
}
