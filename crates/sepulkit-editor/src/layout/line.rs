//! One line of the text, cut into pieces that are shaped by themselves, and broken into rows.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    rc::Rc,
};

use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_linebreak::linebreaks;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Caret, Face, Pool, Shaped, Shaper, faces,
    row::{Item, Row, What, reorder},
};
use crate::{
    boundaries::{ceil_character, floor_character},
    fragment::Chip,
    markdown::{self, Kind},
    text::CHIP,
};

/// Lines with more pieces than this only get the glyphs of what's visible.
const FEW_PIECES: usize = 24;

/// Pieces end after a space, somewhere between these.
const SHORT_PIECE: usize = 48;
const LONG_PIECE: usize = 160;
/// Without any space, they end here at the latest.
const LONGEST_PIECE: usize = 256;

#[derive(Debug)]
pub struct Line<G> {
    pieces: Vec<Piece<G>>,
    /// There is always one.
    rows: Vec<Start>,
    pub is_rtl: bool,
    /// Whether it has letters that tell its direction.
    has_direction: bool,
    looks: u64,
    len: usize,
    /// How many bytes at the start are indentation, so that the other rows start after them.
    prefix: usize,
    indent: f32,
    /// For what it was broken into rows.
    width: f32,
    space: f32,
    /// Pieces that got their glyphs while they weren't visible. They only count once all are done,
    /// so that the text on the screen moves once at most.
    improved: Vec<(usize, Rc<Run<G>>)>,
}

#[derive(Debug)]
struct Piece<G> {
    range: Range<usize>,
    face: Face,
    level: Level,
    content: Content<G>,
    /// Whether a row may end after it.
    can_break: bool,
}

#[derive(Debug)]
enum Content<G> {
    Text { run: Rc<Run<G>>, key: u64 },
    Chip { width: f32 },
    Tab,
}

/// A text with one face and one direction.
#[derive(Debug)]
pub struct Run<G> {
    clusters: Vec<Cluster>,
    /// `None` while the widths are only guessed.
    glyphs: Option<G>,
}

/// What a reader takes for one character.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cluster {
    pub width: f32,
    /// In bytes. The upper bits say whether a row may end after it, and whether it's a space.
    len: u32,
}

const CAN_BREAK: u32 = 1 << 31;
const IS_SPACE: u32 = 1 << 30;

/// Where a row starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Start {
    byte: usize,
    piece: usize,
    cluster: usize,
}

impl Cluster {
    fn new(len: usize, width: f32, can_break: bool, is_space: bool) -> Self {
        let flags = if can_break { CAN_BREAK } else { 0 } | if is_space { IS_SPACE } else { 0 };
        Self {
            width,
            len: len as u32 | flags,
        }
    }

    pub fn len(self) -> usize {
        (self.len & !(CAN_BREAK | IS_SPACE)) as usize
    }

    fn can_break(self) -> bool {
        self.len & CAN_BREAK != 0
    }

    fn is_space(self) -> bool {
        self.len & IS_SPACE != 0
    }
}

impl<G> Run<G> {
    fn new(text: &str, widths: &[(usize, f32)], glyphs: Option<G>) -> Self {
        Self {
            clusters: clusters(text, widths),
            glyphs,
        }
    }

    pub fn glyphs(&self) -> Option<&G> {
        self.glyphs.as_ref()
    }

    fn width_of(&self, clusters: Range<usize>) -> f32 {
        self.clusters[clusters]
            .iter()
            .map(|cluster| cluster.width)
            .sum()
    }
}

impl<G> Piece<G> {
    fn cluster_count(&self) -> usize {
        match &self.content {
            Content::Text { run, .. } => run.clusters.len(),
            Content::Chip { .. } | Content::Tab => 1,
        }
    }

    /// `x` is how far it is from the start of the row, because tabs depend on that.
    fn cluster(&self, index: usize, x: f32, space: f32) -> Cluster {
        match &self.content {
            Content::Text { run, .. } => run.clusters[index],
            Content::Chip { width } => Cluster::new(CHIP.len_utf8(), *width, false, false),
            Content::Tab => {
                let stop = 4. * space;
                Cluster::new(1, stop - x % stop, true, true)
            }
        }
    }

    fn is_final(&self) -> bool {
        !matches!(&self.content, Content::Text { run, .. } if run.glyphs.is_none())
    }

    fn shaped(&self, text: &str, shaper: &impl Shaper<Glyphs = G>) -> Rc<Run<G>> {
        let text = &text[self.range.clone()];
        let Shaped { widths, glyphs } = shaper.shape(text, self.face, self.level.is_rtl());
        Rc::new(Run::new(text, &widths, Some(glyphs)))
    }

    /// Returns whether it didn't have its glyphs before.
    fn shape(&mut self, text: &str, shaper: &impl Shaper<Glyphs = G>) -> bool {
        let is_missing = !self.is_final();
        if is_missing {
            let better = self.shaped(text, shaper);
            if let Content::Text { run, .. } = &mut self.content {
                *run = better;
            }
        }
        is_missing
    }
}

impl<G> Line<G> {
    /// `fallback` says whether the line above runs from right to left.
    pub fn new<'a>(
        text: &str,
        style: &markdown::Line,
        chip: &impl Fn(usize) -> Option<&'a Chip>,
        fallback: bool,
        shaper: &impl Shaper<Glyphs = G>,
        pool: &Pool<G>,
    ) -> Self {
        // Code always runs from left to right.
        let is_code = style.kind.is_code() || style.kind == Kind::Table;
        let direction = if is_code {
            Some(false)
        } else {
            direction(text)
        };
        let is_rtl = direction.unwrap_or(fallback);

        let mut cuts = Cuts {
            text,
            levels: levels(text, is_rtl),
            base: base_level(is_rtl),
            pieces: Vec::new(),
        };
        let indentation = text.len() - text.trim_start_matches(' ').len();
        let indentation = floor_character(text, indentation);
        let mut start = 0;
        for (range, face) in faces(text.len(), style) {
            // An accent after a sign belongs to it.
            let end = match text.as_bytes().get(range.end) {
                Some(next) if !next.is_ascii() => ceil_character(text, range.end),
                _ => range.end,
            };
            // Indentation is as wide as in code. The spaces of other fonts are so narrow that
            // nobody would see what's below what.
            let middle = indentation.clamp(start, end.max(start));
            cuts.add(start..middle, Face::INDENTATION);
            cuts.add(middle..end, face);
            start = end.max(start);
        }

        let is_short = cuts.pieces.len() <= FEW_PIECES;
        let pieces = cuts.pieces.into_iter().map(|(range, face, level)| {
            let content = match &text[range.clone()] {
                "\t" => Content::Tab,
                piece if piece.starts_with(CHIP) => Content::Chip {
                    width: chip(range.start).map_or(0., |chip| shaper.chip_width(chip)),
                },
                piece => {
                    let key = key(piece, face, level.is_rtl());
                    let known = pool.get(&key).cloned();
                    let run = known.unwrap_or_else(|| {
                        // For short lines, that's replaced right below.
                        let widths = if is_short {
                            Vec::new()
                        } else {
                            shaper.estimate(piece, face)
                        };
                        Rc::new(Run::new(piece, &widths, None))
                    });
                    Content::Text { run, key }
                }
            };
            Piece {
                can_break: can_break_at(text, range.end),
                range,
                face,
                level,
                content,
            }
        });
        let mut pieces: Vec<Piece<G>> = pieces.collect();
        if is_short {
            for piece in &mut pieces {
                piece.shape(text, shaper);
            }
        }
        Self {
            pieces,
            rows: vec![Start::default()],
            is_rtl,
            has_direction: direction.is_some(),
            looks: looks(text.len(), style),
            len: text.len(),
            prefix: style.prefix,
            indent: 0.,
            width: -1.,
            space: 0.,
            improved: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether another style would give the same rows.
    pub fn looks_like(&self, style: &markdown::Line) -> bool {
        self.looks == looks(self.len, style)
    }

    pub fn fits_below(&self, is_rtl: bool) -> bool {
        self.has_direction || self.is_rtl == is_rtl
    }

    pub fn recycle(self, pool: &mut Pool<G>) {
        for piece in self.pieces {
            if let Content::Text { run, key } = piece.content {
                pool.insert(key, run);
            }
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// The bytes of a row. Spaces at its end belong to it.
    pub fn row_range(&self, row: usize) -> Range<usize> {
        let end = self.rows.get(row + 1).map_or(self.len, |next| next.byte);
        self.rows[row].byte..end
    }

    /// The row with a position, which counts from the start of the line.
    pub fn row_at(&self, caret: Caret) -> usize {
        let rows = &self.rows;
        let row = rows.partition_point(|start| start.byte <= caret.position) - 1;
        let is_at_start = rows[row].byte == caret.position;
        row - usize::from(is_at_start && !caret.is_before && row > 0)
    }

    /// Whether everything has its glyphs.
    pub fn is_final(&self) -> bool {
        self.pieces.iter().all(Piece::is_final)
    }

    pub fn wrap_to(&mut self, width: f32, space: f32) {
        if (self.width, self.space) != (width, space) {
            (self.width, self.space) = (width, space);
            self.wrap();
        }
    }

    fn wrap(&mut self) {
        self.rows.clear();
        self.rows.push(Start::default());
        self.indent = self.prefix_width();

        let mut here = Start::default();
        let mut x = 0.;
        let mut last_break: Option<(Start, f32)> = None;
        for (index, piece) in self.pieces.iter().enumerate() {
            let count = piece.cluster_count();
            for number in 0..count {
                let cluster = piece.cluster(number, x, self.space);
                // Spaces may stick out, because nobody sees them.
                while !cluster.is_space() && x + cluster.width > self.room_in(self.rows.len() - 1) {
                    if let Some((start, before)) = last_break.take() {
                        self.rows.push(start);
                        x -= before;
                    } else if self.rows.last().is_some_and(|row| row.byte < here.byte) {
                        self.rows.push(here);
                        x = 0.;
                    } else {
                        // Wider than the whole view.
                        break;
                    }
                }
                x += cluster.width;
                let is_last = number + 1 == count;
                here = Start {
                    byte: here.byte + cluster.len(),
                    piece: index + usize::from(is_last),
                    cluster: if is_last { 0 } else { number + 1 },
                };
                if cluster.can_break() || is_last && piece.can_break {
                    last_break = Some((here, x));
                }
            }
        }
    }

    /// How much text fits into a row.
    fn room_in(&self, row: usize) -> f32 {
        self.width - if row == 0 { 0. } else { self.indent }
    }

    fn prefix_width(&self) -> f32 {
        let (mut width, mut at) = (0., 0);
        for piece in &self.pieces {
            for number in 0..piece.cluster_count() {
                if at >= self.prefix {
                    // Deeply nested lists still need room for their text.
                    return f32::min(width, self.width / 2.);
                }
                let cluster = piece.cluster(number, width, self.space);
                width += cluster.width;
                at += cluster.len();
            }
        }
        0.
    }

    /// Gives some rows their glyphs, if they don't have them yet.
    pub fn shape_rows(&mut self, rows: Range<usize>, text: &str, shaper: &impl Shaper<Glyphs = G>) {
        // The real widths can move other pieces into these rows, so look again after each change.
        loop {
            let first = self.rows[rows.start.min(self.rows.len() - 1)].piece;
            let end = match self.rows.get(rows.end) {
                Some(next) => (next.piece + 1).min(self.pieces.len()),
                None => self.pieces.len(),
            };
            let mut has_changed = false;
            for piece in &mut self.pieces[first.min(end)..end] {
                has_changed |= piece.shape(text, shaper);
            }
            if !has_changed {
                return;
            }
            self.wrap();
        }
    }

    /// Shapes one more piece that isn't visible.
    pub fn improve(&mut self, text: &str, shaper: &impl Shaper<Glyphs = G>) {
        let next = self.improved.last().map_or(0, |(index, _)| index + 1);
        let mut rest = self.pieces.iter().enumerate().skip(next);
        if let Some((index, piece)) = rest.find(|(_, piece)| !piece.is_final()) {
            self.improved.push((index, piece.shaped(text, shaper)));
            return;
        }
        for (index, better) in self.improved.drain(..) {
            if let Content::Text { run, .. } = &mut self.pieces[index].content {
                *run = better;
            }
        }
        self.wrap();
    }

    /// A row with everything that's needed to draw it.
    pub fn row(&self, index: usize, text: &str) -> Row<G> {
        let range = self.row_range(index);
        // Spaces at the end follow the direction of the line, whatever is before them.
        let text_end = range.start + text[range.clone()].trim_end_matches([' ', '\t']).len();

        let mut items: Vec<Item<G>> = Vec::new();
        let mut width = 0.;
        let Start {
            mut byte,
            piece: first_piece,
            cluster: mut number,
        } = self.rows[index];
        for piece in &self.pieces[first_piece..] {
            // Two rounds at most: the text, and the spaces after it.
            while byte < range.end && number < piece.cluster_count() {
                let is_text = byte < text_end;
                let end = if is_text { text_end } else { range.end };
                let (start, first) = (byte, number);
                let mut clusters = Vec::new();
                while byte < end && number < piece.cluster_count() {
                    let cluster = piece.cluster(number, width, self.space);
                    width += cluster.width;
                    byte += cluster.len();
                    number += 1;
                    clusters.push(cluster);
                }
                let (what, offset) = match &piece.content {
                    Content::Text { run, .. } => {
                        // How much of the run is to the left of this row's part of it.
                        let left = if piece.level.is_rtl() {
                            number..run.clusters.len()
                        } else {
                            0..first
                        };
                        (What::Text(run.clone()), run.width_of(left))
                    }
                    Content::Chip { .. } => (What::Chip, 0.),
                    Content::Tab => (What::Tab, 0.),
                };
                items.push(Item {
                    range: start..byte,
                    x: 0.,
                    width: clusters.iter().map(|cluster| cluster.width).sum(),
                    level: if is_text {
                        piece.level
                    } else {
                        base_level(self.is_rtl)
                    },
                    face: piece.face,
                    what,
                    run_start: piece.range.start,
                    run_x: -offset,
                    clusters,
                });
            }
            if byte >= range.end {
                break;
            }
            number = 0;
        }

        reorder(&mut items);
        let indent = if index == 0 { 0. } else { self.indent };
        let left = if self.is_rtl {
            self.width - indent - width
        } else {
            indent
        };
        let mut x = left;
        for item in &mut items {
            item.x = x;
            item.run_x += x;
            x += item.width;
        }
        Row {
            range,
            items,
            left,
            right: x,
            is_rtl: self.is_rtl,
        }
    }
}

/// Cuts a line where its looks or its direction change, at chips and tabs, and in between.
struct Cuts<'a> {
    text: &'a str,
    /// For each byte. `None` if everything runs from left to right.
    levels: Option<Vec<Level>>,
    base: Level,
    pieces: Vec<(Range<usize>, Face, Level)>,
}

impl Cuts<'_> {
    fn add(&mut self, range: Range<usize>, face: Face) {
        let mut start = range.start;
        while start < range.end {
            let end = self.piece_end(start, range.end);
            let levels = self.levels.as_ref();
            let level = levels.map_or(self.base, |levels| levels[start]);
            self.pieces.push((start..end, face, level));
            start = end;
        }
    }

    fn piece_end(&self, start: usize, end: usize) -> usize {
        let mut limit = end.min(start + LONGEST_PIECE);
        while !self.text.is_char_boundary(limit) {
            limit -= 1;
        }
        let mut text = &self.text[start..limit];
        match text.find(['\t', CHIP]) {
            Some(0) => return start + text.chars().next().map_or(1, char::len_utf8),
            Some(at) => text = &text[..at],
            None => {}
        }
        if let Some(levels) = &self.levels {
            let levels = &levels[start..start + text.len()];
            let same = levels.iter().take_while(|level| **level == levels[0]);
            text = &text[..same.count()];
        }
        let is_cut_off = start + text.len() == limit && limit < end;
        start + cut(text, is_cut_off)
    }
}

/// Where a piece of a text ends.
///
/// That only depends on what's around the place. After an edit, all pieces further on are the same
/// as before, and they don't have to be shaped again.
fn cut(text: &str, is_cut_off: bool) -> usize {
    let bytes = text.as_bytes();
    let mix = |bytes: &[u8]| {
        let mixed = bytes
            .iter()
            .fold(0_u64, |mixed, &byte| mixed.rotate_left(8) ^ u64::from(byte));
        mixed.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    };
    let mut has_space = false;
    for (at, _) in text.match_indices(' ') {
        let end = at + 1;
        // An accent on a space belongs to it.
        let is_apart = bytes.get(end).is_none_or(u8::is_ascii);
        if !is_apart || end < SHORT_PIECE {
            continue;
        }
        has_space = true;
        if end >= LONG_PIECE || mix(&bytes[end.saturating_sub(8)..end]) >> 62 == 0 {
            return end;
        }
    }
    if !is_cut_off {
        return text.len();
    }
    if !has_space {
        for end in LONG_PIECE..text.len() {
            let is_apart = bytes[end - 1].is_ascii() && bytes[end].is_ascii();
            if is_apart && mix(&bytes[end - 4..end]) >> 58 == 0 {
                return end;
            }
        }
    }
    // The last character may go on after the end.
    let last = text.grapheme_indices(true).next_back();
    match last {
        Some((start, _)) if start > 0 => start,
        _ => text.len(),
    }
}

/// Assigns widths to what a reader takes for characters.
fn clusters(text: &str, widths: &[(usize, f32)]) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::with_capacity(text.len());
    let mut breaks = linebreaks(text).map(|(at, _)| at).peekable();
    let mut widths = widths.iter().copied().peekable();
    let mut end = 0;
    // Several characters can have one glyph, and one character several.
    let (mut group, mut group_width) = (0, 0.);
    for character in text.graphemes(true) {
        end += character.len();
        while let Some((_, width)) = widths.next_if(|(start, _)| *start < end) {
            group_width += width;
        }
        while breaks.next_if(|at| *at < end).is_some() {}
        let can_break = end < text.len() && breaks.peek() == Some(&end);
        let is_space = character.starts_with(char::is_whitespace);
        clusters.push(Cluster::new(character.len(), 0., can_break, is_space));
        if widths.peek().map_or(text.len(), |(start, _)| *start) == end {
            let width = group_width / (clusters.len() - group) as f32;
            for cluster in &mut clusters[group..] {
                cluster.width = width;
            }
            (group, group_width) = (clusters.len(), 0.);
        }
    }
    clusters
}

/// Whether a row may end between two pieces.
fn can_break_at(text: &str, at: usize) -> bool {
    // The rules only look at a few characters.
    let (mut start, mut end) = (at.saturating_sub(24), (at + 12).min(text.len()));
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    while !text.is_char_boundary(end) {
        end += 1;
    }
    at < end && linebreaks(&text[start..end]).any(|(position, _)| start + position == at)
}

fn key(text: &str, face: Face, is_rtl: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    (text, face, is_rtl).hash(&mut hasher);
    hasher.finish()
}

/// Everything about a style that changes the rows.
fn looks(len: usize, style: &markdown::Line) -> u64 {
    let mut hasher = DefaultHasher::new();
    style.prefix.hash(&mut hasher);
    (style.kind.is_code() || style.kind == Kind::Table).hash(&mut hasher);
    faces(len, style).hash(&mut hasher);
    hasher.finish()
}

fn base_level(is_rtl: bool) -> Level {
    if is_rtl { Level::rtl() } else { Level::ltr() }
}

/// Whether the first letter belongs to a script that runs from right to left. `None` if there are
/// no letters.
fn direction(text: &str) -> Option<bool> {
    text.chars()
        .find_map(|character| match bidi_class(character) {
            BidiClass::L => Some(false),
            BidiClass::R | BidiClass::AL => Some(true),
            _ => None,
        })
}

fn levels(text: &str, is_rtl: bool) -> Option<Vec<Level>> {
    let has_rtl = |text: &str| {
        text.chars().any(|character| {
            matches!(
                bidi_class(character),
                BidiClass::R | BidiClass::AL | BidiClass::AN
            )
        })
    };
    let is_needed = is_rtl || !text.is_ascii() && has_rtl(text);
    is_needed.then(|| BidiInfo::new(text, Some(base_level(is_rtl))).levels)
}
