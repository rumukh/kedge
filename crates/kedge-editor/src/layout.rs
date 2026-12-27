//! Breaks the lines of the text into rows, and tells where each character is.
//!
//! Heights are counted in rows, because all rows are equally high. That way nothing jumps when a
//! line becomes a heading or a code block.
//!
//! **Only what's needed is done.** Lines are broken into rows when they come into view, and until
//! then their height is a guess. The scroll position belongs to a character and not to a height, so
//! a wrong guess doesn't move what's on the screen.
//!
//! **Very long lines** are cut into pieces that keep their glyphs. A key press only shapes the
//! piece that it changes, however long the line is.

use std::{collections::HashMap, ops::Range, rc::Rc};

use crate::{
    boundaries::{next_character, previous_character},
    document::{Damage, Document, DocumentId},
    fragment::Chip,
    markdown::{self, Kind, Style},
    text::LineChange,
};

mod line;
mod row;
#[cfg(test)]
mod tests;

use line::{Line, Run};
use row::Character;
pub use row::{Item, Row, What};

/// How a piece of text is drawn, as far as that changes its width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Face {
    pub size: Size,
    pub is_code: bool,
    pub is_bold: bool,
    pub is_italic: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Size {
    #[default]
    Usual,
    Large,
    Larger,
}

impl Face {
    const INDENTATION: Self = Self {
        size: Size::Usual,
        is_code: true,
        is_bold: false,
        is_italic: false,
    };

    fn of(kind: Kind, style: Style) -> Self {
        // The signs keep the looks of the text around them. Otherwise they would change their
        // width when the last one is typed.
        let is_sign = style.has(Style::MARKUP);
        Self {
            size: match kind {
                Kind::Heading(1) => Size::Larger,
                Kind::Heading(2) => Size::Large,
                _ => Size::Usual,
            },
            is_code: is_code(kind) || style.has(Style::CODE) && !is_sign,
            is_bold: matches!(kind, Kind::Heading(_)) || style.has(Style::STRONG) && !is_sign,
            is_italic: style.has(Style::EMPHASIS) && !is_sign,
        }
    }
}

/// Tables look like code, because their columns are aligned with spaces.
fn is_code(kind: Kind) -> bool {
    kind.is_code() || kind == Kind::Table
}

/// Knows the fonts.
pub trait Shaper {
    /// What it needs to draw a piece of text.
    type Glyphs;

    /// Never gets a line end, a tab or a chip.
    fn shape(&self, text: &str, face: Face, is_rtl: bool) -> Shaped<Self::Glyphs>;

    /// The same widths without the glyphs. It has to be quick, but may be a little wrong.
    fn estimate(&self, text: &str, face: Face) -> Vec<(usize, f32)>;

    fn chip_width(&self, chip: &Chip) -> f32;

    /// How wide a space in code is.
    fn space(&self) -> f32;
}

pub struct Shaped<G> {
    /// Where each group of glyphs starts in the text, and how wide it is. In the order of the text,
    /// also if that runs from right to left.
    pub widths: Vec<(usize, f32)>,
    pub glyphs: G,
}

/// What the rows are made from.
pub struct Source<'a, S> {
    pub document: &'a Document,
    pub shaper: &'a S,
}

impl<S> Clone for Source<'_, S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for Source<'_, S> {}

/// A place for the cursor.
///
/// Where a line continues in the next row, one position is in two places: at the end of the one row
/// and at the start of the next one. The same happens where the direction of the text changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub position: usize,
    /// Whether it belongs to the character after it, or to the one before it.
    pub is_before: bool,
}

/// Text that was shaped, by its content.
type Pool<G> = HashMap<u64, Rc<Run<G>>>;

#[derive(Debug)]
pub struct Layout<G> {
    /// The one that the rows belong to.
    document: Option<DocumentId>,
    width: f32,
    lines: Vec<Entry<G>>,
    /// Pieces of lines that were just changed, because most of them are needed again.
    pool: Pool<G>,
    top: Top,
}

/// It's small, because the scroll bar needs to know about all lines in each frame.
#[derive(Debug)]
struct Entry<G> {
    line: Option<Box<Line<G>>>,
    /// Only counts if there's a line.
    rows: u32,
    /// Its style may be different now.
    is_stale: bool,
}

impl<G> Default for Entry<G> {
    fn default() -> Self {
        Self {
            line: None,
            rows: 0,
            is_stale: false,
        }
    }
}

/// What's at the upper edge of the view.
#[derive(Clone, Copy, Debug, Default)]
struct Top {
    line: usize,
    /// The start of the row, counted from the start of the line.
    byte: usize,
    /// How much of the row is above the edge, from 0 to 1.
    hidden: f32,
}

/// A row, and how much of it is above some edge.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
struct Place {
    line: usize,
    row: usize,
    hidden: f32,
}

/// What's at a point of the view.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// The closest place for the cursor.
    pub caret: Caret,
    /// The character right there, if there is one.
    pub character: Option<Under>,
}

/// The character under a point.
#[derive(Clone, Debug, PartialEq)]
pub struct Under {
    pub range: Range<usize>,
    /// Its left and right edge.
    pub edges: Range<f32>,
    /// Whether the point is well inside of it.
    pub is_in_the_middle: bool,
}

/// Where the cursor is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Location {
    pub line: usize,
    /// The row in the line.
    pub row: usize,
    /// From the left edge.
    pub x: f32,
}

/// A row on the screen.
#[derive(Debug)]
pub struct Visible<G> {
    pub line: usize,
    /// In the line.
    pub index: usize,
    /// How many rows it's below the upper edge of the view.
    pub y: f32,
    pub row: Row<G>,
}

impl<G> Default for Layout<G> {
    fn default() -> Self {
        Self {
            document: None,
            width: 0.,
            lines: vec![Entry::default()],
            pool: HashMap::new(),
            top: Top::default(),
        }
    }
}

impl<G> Layout<G> {
    /// Forgets all glyphs, because the fonts are different now.
    pub fn reset(&mut self) {
        self.pool.clear();
        self.lines.fill_with(Entry::default);
    }

    /// Takes over what has changed in the document, which can also be another one now. Call this
    /// before anything else. Returns the changes, for others who follow the document.
    pub fn update(&mut self, document: &mut Document, width: f32) -> Vec<Damage> {
        self.width = width;
        let all_damage = document.take_damage();
        if self.document != Some(document.id()) {
            self.document = Some(document.id());
            let lines = document.text().line_count();
            self.lines = (0..lines).map(|_| Entry::default()).collect();
            self.top = Top::default();
            return all_damage;
        }
        for damage in &all_damage {
            let LineChange { first, old, new } = damage.lines;
            let added = (0..new).map(|_| Entry::default());
            for removed in self.lines.splice(first..first + old, added) {
                if let Some(line) = removed.line {
                    line.recycle(&mut self.pool);
                }
            }
            for line in &mut self.lines[damage.restyled.clone()] {
                line.is_stale = true;
            }
            let top = &mut self.top.line;
            if *top >= first + old {
                *top = *top - old + new;
            } else {
                *top = (*top).min(first + new - 1);
            }
        }
        debug_assert_eq!(self.lines.len(), document.text().line_count());
        all_damage
    }

    fn line<S: Shaper<Glyphs = G>>(&mut self, index: usize, from: Source<S>) -> &Line<G> {
        // Without letters, a line has the direction of the one above it.
        let above = index.checked_sub(1).map(|above| &self.lines[above]);
        let above = above.and_then(|entry| entry.line.as_ref());
        let is_rtl = above.is_some_and(|line| line.is_rtl);

        let Entry {
            line,
            rows,
            is_stale,
        } = &mut self.lines[index];
        let document = from.document;
        let is_current = line.as_ref().is_some_and(|line| {
            line.fits_below(is_rtl) && !(*is_stale && !line.looks_like(document.style(index)))
        });
        *is_stale = false;
        if !is_current {
            if let Some(old) = line.take() {
                old.recycle(&mut self.pool);
            }
            let start = document.text().line_start(index);
            *line = Some(Box::new(Line::new(
                document.text().line(index),
                document.style(index),
                &|at| document.chip_at(start + at),
                is_rtl,
                from.shaper,
                &self.pool,
            )));
        }
        let line = line.as_mut().expect("it was just made");
        line.wrap_to(self.width, from.shaper.space());
        *rows = line.row_count() as u32;
        line
    }

    /// A line that has the glyphs of some rows, or everything that [`Line::improve`] can do for it.
    fn better_line<S: Shaper<Glyphs = G>>(
        &mut self,
        index: usize,
        shown: Option<Range<usize>>,
        from: Source<S>,
    ) -> &Line<G> {
        self.line(index, from);
        let entry = &mut self.lines[index];
        let line = entry.line.as_mut().expect("it was just made");
        let text = from.document.text().line(index);
        match shown {
            Some(rows) => line.shape_rows(rows, text, from.shaper),
            None => line.improve(text, from.shaper),
        }
        entry.rows = line.row_count() as u32;
        line
    }

    /// The number of rows, but only counted up to a limit.
    pub fn count_rows<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, limit: usize) -> usize {
        let mut rows = 0;
        for index in 0..self.lines.len() {
            rows += self.line(index, from).row_count();
            if rows >= limit {
                return limit;
            }
        }
        rows
    }

    /// The rows in a view of the given height.
    pub fn visible<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        height: f32,
    ) -> Vec<Visible<G>> {
        self.stay_inside(from, height);
        let Place {
            line: mut index,
            mut row,
            hidden,
        } = self.top_place(from);
        let mut visible = Vec::new();
        let mut y = -hidden;
        while y < height && index < self.lines.len() {
            let text = from.document.text().line(index);
            let shown = row..row + (height - y).ceil() as usize;
            let line = self.better_line(index, Some(shown), from);
            row = row.min(line.row_count() - 1);
            while y < height && row < line.row_count() {
                visible.push(Visible {
                    line: index,
                    index: row,
                    y,
                    row: line.row(row, text),
                });
                y += 1.;
                row += 1;
            }
            (index, row) = (index + 1, 0);
        }
        self.pool.clear();
        visible
    }

    fn top_place<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>) -> Place {
        let Top { line, byte, hidden } = self.top;
        let position = byte.min(self.line(line, from).len());
        let row = self.line(line, from).row_at(Caret {
            position,
            is_before: true,
        });
        Place { line, row, hidden }
    }

    fn set_top<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, place: Place) {
        let Place { line, row, hidden } = place;
        let byte = self.line(line, from).row_range(row).start;
        self.top = Top { line, byte, hidden };
    }

    /// Doesn't let the view go beyond the last row.
    fn stay_inside<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, height: f32) {
        let top = self.top_place(from);
        let mut below = -top.hidden - top.row as f32;
        for index in top.line..self.lines.len() {
            below += self.line(index, from).row_count() as f32;
            if below >= height {
                return;
            }
        }
        let line = self.lines.len() - 1;
        let end = Place {
            line,
            row: self.line(line, from).row_count() - 1,
            hidden: 1.,
        };
        let top = self.go_up(from, end, height);
        self.set_top(from, top);
    }

    /// The place some rows further up, or the first one.
    fn go_up<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, place: Place, rows: f32) -> Place {
        let Place {
            mut line,
            mut row,
            hidden,
        } = place;
        let mut left = rows - hidden;
        while left > 0. {
            if row > 0 {
                let step = (left.ceil() as usize).min(row);
                row -= step;
                left -= step as f32;
            } else if line > 0 {
                line -= 1;
                row = self.line(line, from).row_count() - 1;
                left -= 1.;
            } else {
                left = 0.;
            }
        }
        Place {
            line,
            row,
            hidden: -left,
        }
    }

    /// The place some rows further down, or the end of the last one.
    fn go_down<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        place: Place,
        rows: f32,
    ) -> Place {
        let Place {
            mut line,
            mut row,
            hidden,
        } = place;
        let mut left = rows + hidden;
        loop {
            let last = self.line(line, from).row_count() - 1;
            let step = (left as usize).min(last - row);
            row += step;
            left -= step as f32;
            if left < 1. || line + 1 == self.lines.len() {
                return Place {
                    line,
                    row,
                    hidden: left.min(1.),
                };
            }
            (line, row) = (line + 1, 0);
            left -= 1.;
        }
    }

    /// Scrolls down by some rows, or up if they are negative.
    pub fn scroll<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, rows: f32) {
        let top = self.top_place(from);
        let top = if rows < 0. {
            self.go_up(from, top, -rows)
        } else {
            self.go_down(from, top, rows)
        };
        self.set_top(from, top);
    }

    /// Scrolls just as far as it takes to see the whole row with the cursor.
    pub fn reveal<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, caret: Caret, height: f32) {
        let row = self.place_of(from, caret);
        let top = self.top_place(from);
        let end = Place { hidden: 1., ..row };
        let highest = self.go_up(from, end, height);
        if row <= top {
            self.set_top(from, row);
        } else if top < highest {
            self.set_top(from, highest);
        }
    }

    fn place_of<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, caret: Caret) -> Place {
        let text = from.document.text();
        let index = text.line_at(caret.position);
        let caret = Caret {
            position: caret.position - text.line_start(index),
            ..caret
        };
        // The borders of the rows are only final once the text around them has its glyphs.
        let row = self.line(index, from).row_at(caret);
        let line = self.better_line(index, Some(row.saturating_sub(1)..row + 2), from);
        Place {
            line: index,
            row: line.row_at(caret),
            hidden: 0.,
        }
    }

    fn caret_row<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        caret: Caret,
    ) -> (Location, Row<G>) {
        let Place { line, row, .. } = self.place_of(from, caret);
        let text = from.document.text();
        let content = self.line(line, from).row(row, text.line(line));
        let x = content.x_of(caret.position - text.line_start(line), caret.is_before);
        (Location { line, row, x }, content)
    }

    pub fn locate<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, caret: Caret) -> Location {
        self.caret_row(from, caret).0
    }

    /// How many rows a place is below the upper edge of the view. Negative if it's above.
    pub fn distance<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, to: Location) -> f32 {
        let top = self.top_place(from);
        let rows = |this: &mut Self, lines: Range<usize>| {
            let rows = lines.map(|index| this.line(index, from).row_count());
            rows.sum::<usize>() as f32
        };
        let between = if to.line >= top.line {
            rows(self, top.line..to.line)
        } else {
            -rows(self, to.line..top.line)
        };
        between + to.row as f32 - top.row as f32 - top.hidden
    }

    /// What's at a point of the view. `y` counts in rows.
    pub fn hit<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, x: f32, y: f32) -> Hit {
        let top = self.top_place(from);
        let place = if y < 0. {
            self.go_up(from, top, -y)
        } else {
            self.go_down(from, top, y)
        };
        let text = from.document.text();
        let (start, content) = (text.line_start(place.line), text.line(place.line));
        let line = self.better_line(place.line, Some(place.row..place.row + 1), from);
        let row = line.row(place.row.min(line.row_count() - 1), content);
        let (byte, is_before) = row.hit(x);
        let is_below = place.hidden >= 1.;
        let character = row.character_at(x).filter(|_| !is_below);
        Hit {
            caret: Caret {
                position: start + byte,
                is_before,
            },
            character: character.map(|character| {
                let Character {
                    range, left, right, ..
                } = character;
                let margin = (right - left) / 8.;
                Under {
                    range: start + range.start..start + range.end,
                    is_in_the_middle: left + margin < x && x < right - margin,
                    edges: left..right,
                }
            }),
        }
    }

    /// Where the cursor gets to if it moves up or down, but keeps its distance from the left edge.
    /// `None` if there are no rows in that direction.
    pub fn move_by_rows<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        caret: Caret,
        rows: isize,
        x: f32,
    ) -> Option<Caret> {
        let start = self.place_of(from, caret);
        let distance = rows.unsigned_abs() as f32;
        let end = if rows < 0 {
            self.go_up(from, start, distance)
        } else {
            self.go_down(from, start, distance)
        };
        if (end.line, end.row) == (start.line, start.row) {
            return None;
        }
        let text = from.document.text();
        let line = self.better_line(end.line, Some(end.row..end.row + 1), from);
        let row = line.row(end.row.min(line.row_count() - 1), text.line(end.line));
        let (byte, is_before) = row.hit(x);
        Some(Caret {
            position: text.line_start(end.line) + byte,
            is_before,
        })
    }

    /// Where the cursor gets to if it moves by one character to the left or to the right.
    pub fn move_by_character<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        caret: Caret,
        is_right: bool,
    ) -> Caret {
        let text = from.document.text();
        let index = text.line_at(caret.position);
        let (start, len) = (text.line_start(index), text.line(index).len());
        let (_, row) = self.caret_row(from, caret);
        let next = row.next_to(caret.position - start, caret.is_before, is_right);
        if let Some((byte, is_before)) = next {
            // At the end of a row, the cursor goes to the start of the next one.
            let is_row_end = byte == row.range.end && byte < len;
            return Caret {
                position: start + byte,
                is_before: is_before || is_row_end,
            };
        }
        let content = text.as_str();
        let range = start + row.range.start..start + row.range.end;
        if is_right != row.is_rtl {
            if range.end == content.len() {
                return caret;
            }
            Caret {
                position: next_character(content, range.end),
                is_before: row.range.end == len,
            }
        } else {
            if range.start == 0 {
                return caret;
            }
            Caret {
                position: previous_character(content, range.start),
                is_before: false,
            }
        }
    }

    /// The start or the end of the row with the cursor.
    pub fn row_edge<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        caret: Caret,
        is_end: bool,
    ) -> Caret {
        let Place { line, row, .. } = self.place_of(from, caret);
        let range = self.line(line, from).row_range(row);
        let byte = if is_end { range.end } else { range.start };
        Caret {
            position: from.document.text().line_start(line) + byte,
            is_before: !is_end,
        }
    }

    /// Whether the line with a position runs from right to left.
    pub fn is_rtl<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, position: usize) -> bool {
        let index = from.document.text().line_at(position);
        self.line(index, from).is_rtl
    }

    fn known_or_guessed_rows<S: Shaper<Glyphs = G>>(&self, from: Source<S>, index: usize) -> usize {
        match &self.lines[index] {
            Entry {
                line: Some(_),
                rows,
                ..
            } => *rows as usize,
            _ => {
                let bytes = from.document.text().line_range(index).len() as f32;
                (bytes * from.shaper.space() / self.width.max(1.)) as usize + 1
            }
        }
    }

    /// How many rows are above the view, and how many there are in total. Both can be guesses.
    pub fn extent<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>) -> (f32, f32) {
        let top = self.top_place(from);
        let rows = |lines: Range<usize>| {
            let rows = lines.map(|index| self.known_or_guessed_rows(from, index));
            rows.sum::<usize>() as f32
        };
        let above = rows(0..top.line);
        let total = above + rows(top.line..self.lines.len());
        (above + top.row as f32 + top.hidden, total)
    }

    /// Scrolls to where a number of rows is above the view.
    pub fn scroll_to<S: Shaper<Glyphs = G>>(&mut self, from: Source<S>, above: f32) {
        let mut left = above.max(0.);
        let mut line = 0;
        loop {
            let rows = self.known_or_guessed_rows(from, line) as f32;
            if left < rows || line + 1 == self.lines.len() {
                break;
            }
            left -= rows;
            line += 1;
        }
        let row = (left as usize).min(self.line(line, from).row_count() - 1);
        let hidden = (left - row as f32).min(1.);
        self.set_top(from, Place { line, row, hidden });
    }

    /// Uses spare time to replace guesses with facts, so that the scroll bar gets exact. Returns
    /// whether there's more to do.
    pub fn improve<S: Shaper<Glyphs = G>>(
        &mut self,
        from: Source<S>,
        mut has_time: impl FnMut() -> bool,
    ) -> bool {
        for index in 0..self.lines.len() {
            let entry = &self.lines[index];
            if !entry.is_stale && entry.line.as_ref().is_some_and(|line| line.is_final()) {
                continue;
            }
            loop {
                if !has_time() {
                    return true;
                }
                if self.line(index, from).is_final() {
                    break;
                }
                self.better_line(index, None, from);
            }
        }
        false
    }
}

/// The parts of a line with their faces, without gaps.
fn faces(len: usize, style: &markdown::Line) -> Vec<(Range<usize>, Face)> {
    let mut faces: Vec<(Range<usize>, Face)> = Vec::new();
    let mut add = |range: Range<usize>, looks: Style| {
        let face = Face::of(style.kind, looks);
        match faces.last_mut() {
            _ if range.is_empty() => {}
            Some((last, same)) if *same == face => last.end = range.end,
            _ => faces.push((range, face)),
        }
    };
    let mut at = 0;
    for span in &style.spans {
        add(at..span.range.start, Style::default());
        add(span.range.clone(), span.style);
        at = span.range.end;
    }
    add(at..len, Style::default());
    faces
}
