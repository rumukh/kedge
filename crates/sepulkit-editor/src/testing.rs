//! Helps tests to make up texts and edits, and stands in for real fonts.

use std::{cell::Cell, ops::Range};

use sepulkit_core::blob::BlobId;

use crate::{
    content::{Image, Selection},
    document::Document,
    fragment::{Chip, Fragment},
    layout::{Face, Shaped, Shaper},
};

/// The same seed always gives the same texts and edits.
pub struct Random(u64);

/// Pieces that are likely to find mistakes: Markdown, several scripts, and characters that belong
/// together.
const PIECES: &[&str] = &[
    "a",
    "b",
    "word",
    " ",
    " ",
    " ",
    "  ",
    "    ",
    "\n",
    "\n",
    "\n\n",
    "*",
    "**",
    "_",
    "`",
    "```\n",
    "```",
    "~~",
    "- ",
    "* ",
    "1. ",
    "2) ",
    "> ",
    "# ",
    "## ",
    "[",
    "](",
    ")",
    "[x](y)",
    "[x]",
    "[x]: https://a.b\n",
    "|",
    "|-|\n",
    "---",
    "===",
    "\\",
    "<b>",
    "<!--",
    "-->",
    "https://a.b/c_d",
    "\t",
    "é",
    "e\u{301}",
    "\u{301}",
    "ש",
    "שלום",
    "عربي",
    "日本",
    "を",
    "😀",
    "👨‍👩‍👧",
    "🇳🇱",
    "\u{fe0f}",
    "\u{200d}",
    ".",
    ",",
    "'",
    "!",
];

/// How often to repeat a test. `SEPULKIT_EDITOR_ROUNDS=100` makes all of them 100 times as long.
pub fn rounds(usual: usize) -> usize {
    let factor = std::env::var("SEPULKIT_EDITOR_ROUNDS").ok();
    usual * factor.and_then(|factor| factor.parse().ok()).unwrap_or(1)
}

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// Below `end`, or 0.
    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as usize) % end.max(1)
    }

    pub fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    /// Up to `pieces` pieces.
    pub fn text(&mut self, pieces: usize) -> String {
        (0..self.below(pieces + 1))
            .map(|_| self.one_of(PIECES))
            .collect()
    }

    /// A position between two characters.
    pub fn position_in(&mut self, text: &str) -> usize {
        let mut position = self.below(text.len() + 1);
        while !text.is_char_boundary(position) {
            position -= 1;
        }
        position
    }

    /// Mostly short, and often empty.
    pub fn range_in(&mut self, text: &str) -> Range<usize> {
        let start = self.position_in(text);
        let longest = self.one_of(&[0, 0, 3, 10, 1_000]);
        let rest = &text[start..];
        let mut end = self.below(longest.min(rest.len()) + 1);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        start..start + end
    }
}

/// A font in which everything is one wide, except for bold text (1.5), Chinese characters (2) and
/// accents (0).
#[derive(Default)]
pub struct Font {
    pub shaped: Cell<usize>,
    /// How wrong the guesses are.
    pub error: f32,
}

impl Font {
    fn widths(&self, text: &str, face: Face, factor: f32) -> Vec<(usize, f32)> {
        let widths = text.char_indices().map(|(at, character)| {
            let width = match character {
                '\u{300}'..='\u{36f}' | '\u{200d}' | '\u{fe0f}' => 0.,
                '\u{3000}'..='\u{9fff}' => 2.,
                _ if face.is_bold => 1.5,
                _ => 1.,
            };
            (at, width * factor)
        });
        widths.collect()
    }
}

impl Shaper for Font {
    type Glyphs = String;

    fn shape(&self, text: &str, face: Face, _: bool) -> Shaped<String> {
        assert!(!text.contains(['\n', '\t', '\u{fffc}']));
        self.shaped.set(self.shaped.get() + 1);
        Shaped {
            widths: self.widths(text, face, 1.),
            glyphs: text.into(),
        }
    }

    fn estimate(&self, text: &str, face: Face) -> Vec<(usize, f32)> {
        self.widths(text, face, 1. + self.error)
    }

    fn chip_width(&self, _: &Chip) -> f32 {
        5.
    }

    fn space(&self) -> f32 {
        1.
    }
}

pub fn image() -> Image {
    Image {
        blob: BlobId("1".into()),
        media_type: "image/png".into(),
        width: 1,
        height: 1,
        name: None,
        content: None,
    }
}

/// `‸` is the cursor. `«a»` is a selection with the cursor at its end, `»a«` one with the cursor at
/// its start.
pub fn document(marked: &str) -> Document {
    let mut text = String::new();
    let (mut anchor, mut head) = (None, None);
    let mut opened = None;
    for character in marked.chars() {
        match (character, opened) {
            ('‸', _) => (anchor, head) = (Some(text.len()), Some(text.len())),
            ('«' | '»', None) => {
                opened = Some(character);
                *(if character == '«' {
                    &mut anchor
                } else {
                    &mut head
                }) = Some(text.len());
            }
            ('«' | '»', Some(first)) => {
                *(if first == '«' {
                    &mut head
                } else {
                    &mut anchor
                }) = Some(text.len());
            }
            _ => text.push(character),
        }
    }
    let selection = Selection {
        anchor: anchor.unwrap_or(text.len()),
        head: head.unwrap_or(text.len()),
    };
    Document::new(&Fragment::from_text(&text), selection)
}

pub fn marked(document: &Document) -> String {
    let mut text = document.text().as_str().to_owned();
    let Selection { anchor, head } = document.selection();
    if anchor == head {
        text.insert(head, '‸');
    } else {
        text.insert(anchor.max(head), if anchor < head { '»' } else { '«' });
        text.insert(anchor.min(head), if anchor < head { '«' } else { '»' });
    }
    text
}
