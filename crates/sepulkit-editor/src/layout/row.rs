//! One row on the screen: what's in it from left to right, and where the cursor can be.

use std::{ops::Range, rc::Rc};

use unicode_bidi::Level;

use super::{
    Face,
    line::{Cluster, Run},
};

/// All positions count from the start of the line, and all distances from the left edge.
#[derive(Debug)]
pub struct Row<G> {
    pub range: Range<usize>,
    /// From left to right.
    pub items: Vec<Item<G>>,
    pub left: f32,
    pub right: f32,
    /// Whether the line runs from right to left.
    pub is_rtl: bool,
}

/// A part of a row that's drawn in one go.
#[derive(Debug)]
pub struct Item<G> {
    pub range: Range<usize>,
    pub x: f32,
    pub width: f32,
    pub(super) level: Level,
    pub face: Face,
    pub what: What<G>,
    /// Where the text of the run starts in the line. Its glyphs count from there.
    pub run_start: usize,
    /// Where its glyphs start. A row can begin in the middle of a run.
    pub run_x: f32,
    /// In the order of the text.
    pub(super) clusters: Vec<Cluster>,
}

#[derive(Debug)]
pub enum What<G> {
    Text(Rc<Run<G>>),
    Chip,
    Tab,
}

impl<G> Item<G> {
    /// The characters with their left and right edges, from left to right.
    fn characters(&self) -> Vec<Character> {
        let is_rtl = self.level.is_rtl();
        let mut byte = self.range.start;
        let mut x = if is_rtl { self.x + self.width } else { self.x };
        let characters = self.clusters.iter().map(|cluster| {
            let start = byte;
            byte += cluster.len();
            let (left, right) = if is_rtl {
                (x - cluster.width, x)
            } else {
                (x, x + cluster.width)
            };
            x = if is_rtl { left } else { right };
            Character {
                range: start..byte,
                left,
                right,
                is_rtl,
            }
        });
        let mut characters: Vec<Character> = characters.collect();
        if is_rtl {
            characters.reverse();
        }
        characters
    }
}

#[derive(Debug)]
pub(super) struct Character {
    pub range: Range<usize>,
    pub left: f32,
    pub right: f32,
    is_rtl: bool,
}

impl Character {
    /// The cursor to the left or to the right of it, as in [`Caret`](super::Caret).
    fn edge(&self, is_right: bool) -> (usize, bool) {
        if is_right == self.is_rtl {
            (self.range.start, true)
        } else {
            (self.range.end, false)
        }
    }
}

impl<G> Row<G> {
    pub(super) fn characters(&self) -> Vec<Character> {
        self.items.iter().flat_map(Item::characters).collect()
    }

    /// How many characters are to the left of the cursor.
    fn gap(&self, characters: &[Character], byte: usize, is_before: bool) -> usize {
        let after = characters.iter().position(|c| c.range.start == byte);
        let before = characters.iter().position(|c| c.range.end == byte);
        let next_to = if is_before {
            after
                .map(|index| (index, true))
                .or(before.map(|index| (index, false)))
        } else {
            before
                .map(|index| (index, false))
                .or(after.map(|index| (index, true)))
        };
        match next_to {
            Some((index, is_start)) => index + usize::from(is_start == characters[index].is_rtl),
            None => 0,
        }
    }

    /// Where to draw the cursor.
    pub fn x_of(&self, byte: usize, is_before: bool) -> f32 {
        let characters = self.characters();
        let gap = self.gap(&characters, byte, is_before);
        match (gap.checked_sub(1), characters.get(gap)) {
            (_, Some(next)) => next.left,
            (Some(last), None) => characters[last].right,
            (None, None) => self.left,
        }
    }

    /// The place for the cursor that's closest to a point.
    pub fn hit(&self, x: f32) -> (usize, bool) {
        let characters = self.characters();
        let at = characters.partition_point(|character| character.right <= x);
        let Some(character) = characters.get(at).or(characters.last()) else {
            return (self.range.start, true);
        };
        character.edge(x > (character.left + character.right) / 2.)
    }

    /// The character under a point, if there is one.
    pub(super) fn character_at(&self, x: f32) -> Option<Character> {
        let mut characters = self.characters().into_iter();
        characters.find(|character| (character.left..character.right).contains(&x))
    }

    /// The next place for the cursor to the left or to the right. `None` at the end of the row.
    pub fn next_to(&self, byte: usize, is_before: bool, is_right: bool) -> Option<(usize, bool)> {
        let characters = self.characters();
        let gap = self.gap(&characters, byte, is_before);
        let next = if is_right {
            characters.get(gap)
        } else {
            gap.checked_sub(1).map(|index| &characters[index])
        };
        next.map(|character| character.edge(is_right))
    }

    /// Where a part of the text is. That can be several places if the direction changes in it.
    pub fn parts(&self, range: &Range<usize>) -> Vec<Range<f32>> {
        let mut parts: Vec<Range<f32>> = Vec::new();
        for character in self.characters() {
            if character.range.start >= range.end || character.range.end <= range.start {
                continue;
            }
            match parts.last_mut() {
                Some(last) if character.left - last.end < 0.01 => last.end = character.right,
                _ => parts.push(character.left..character.right),
            }
        }
        parts
    }
}

/// Puts items into the order in which they're seen, from left to right. Each level turns around
/// everything in it, starting with the innermost.
pub fn reorder<G>(items: &mut [Item<G>]) {
    let levels = items.iter().map(|item| item.level.number());
    let highest = levels.clone().max().unwrap_or(0);
    let lowest_odd = levels.filter(|level| level % 2 == 1).min();
    let Some(lowest_odd) = lowest_odd else {
        return;
    };
    for level in (lowest_odd..=highest).rev() {
        let mut start = 0;
        while start < items.len() {
            let inside = items[start..].iter();
            let len = inside
                .take_while(|item| item.level.number() >= level)
                .count();
            items[start..start + len].reverse();
            start += len.max(1);
        }
    }
}
