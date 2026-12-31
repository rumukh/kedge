//! How a board looks.
//!
//! All of it is painted at once, in one layer. Neighbours with the same colour are one rectangle, and
//! a text that's in many cells is only laid out once. So GPUI can also show the last picture of it
//! again in next to no time.

use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, LazyLock},
};

use gpui_kit::{prelude::*, *};
use sepulkit_link::extensions::{Place, parts::is_number};

use super::{
    palette::{Class, Look, Palette},
    row::{RowView, Shared},
};
use crate::{
    document::Key,
    parts::{Board, Cell, Lines, Paint},
    spot::Spot,
};

mod grid;
mod letters;

use grid::Grid;
use letters::{LINE, Letters, Needs, Widths, fitting, readable, sizes, wrap};

/// Cells aren't wider than this, as a multiple of the font's size.
const LARGEST: f32 = 4.5;

/// Whatever is asked how wide it is has this size.
const REFERENCE: f32 = 20.0;

/// Fonts with signs in one colour, for all systems. Otherwise, Windows takes the one with emoji.
static PLAIN: LazyLock<FontFallbacks> = LazyLock::new(|| {
    let fonts = [
        "Segoe UI Symbol",
        "Apple Symbols",
        "Noto Sans Symbols2",
        "Noto Sans Symbols",
        "DejaVu Sans",
    ];
    FontFallbacks::from_fonts(fonts.map(Into::into).into())
});

// --- Finding cells again

/// A board on the screen.
struct Placed {
    /// Its number in its row.
    number: usize,
    board: Arc<Board>,
    grid: Grid,
    bounds: Bounds<Pixels>,
}

/// All boards on the screen.
#[derive(Default)]
pub struct Boards {
    /// By the rows that they're in.
    placed: RefCell<HashMap<Key, Vec<Placed>>>,
    /// In the font of the palette that these belong to.
    widths: RefCell<Widths>,
}

/// The cell of a board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointed {
    pub row: Key,
    /// The number of the board in its row.
    pub board: usize,
    /// Its number among what the user can touch, if they can do something with it.
    pub control: Option<usize>,
    pub cell: Place,
}

impl Boards {
    /// The row is drawn again.
    pub fn forget(&self, row: Key) {
        self.placed.borrow_mut().remove(&row);
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.placed.borrow_mut().retain(|row, _| is_there(*row));
    }

    fn add(&self, row: Key, placed: Placed) {
        let mut boards = self.placed.borrow_mut();
        let boards = boards.entry(row).or_default();
        boards.retain(|it| it.number != placed.number);
        boards.push(placed);
    }

    /// The cell at a point of the window.
    pub fn at(&self, at: Point<Pixels>) -> Option<Pointed> {
        let boards = self.placed.borrow();
        let mut all = boards.iter().flat_map(|(row, boards)| {
            let boards = boards.iter();
            boards.map(|board| (*row, board))
        });
        all.find_map(|(row, placed)| {
            let inside = at - placed.bounds.origin;
            Some(Pointed {
                row,
                board: placed.number,
                control: placed.board.control,
                cell: placed.grid.at(inside.x.into(), inside.y.into())?,
            })
        })
    }

    /// What the mouse shows if it rests on a cell, and where the board is.
    pub fn title(&self, pointed: Pointed) -> Option<(String, Bounds<Pixels>)> {
        let boards = self.placed.borrow();
        let boards = boards.get(&pointed.row)?;
        let placed = boards.iter().find(|it| it.number == pointed.board)?;
        let title = &placed.board.cell(pointed.cell)?.title;
        (!title.is_empty()).then(|| (title.clone(), placed.bounds))
    }

    /// Where a cell is in the window.
    pub fn place(&self, id: &str, cell: Place) -> Option<Bounds<Pixels>> {
        let boards = self.placed.borrow();
        let placed = boards.values().flatten().find(|it| it.board.id == id)?;
        placed.board.cell(cell)?;
        Some(placed.grid.inside(cell) + placed.bounds.origin)
    }
}

// --- Painting

struct Painting {
    board: Arc<Board>,
    grid: Grid,
    shared: Rc<Shared>,
    /// Where the cursor is, and whether the keyboard is there.
    cursor: Option<(Place, bool)>,
    /// The keyboard is there, but the cursor isn't in any cell yet.
    is_reached: bool,
    /// The cell below the mouse, if something happens on a click.
    pointed: Option<Place>,
}

/// What all cells of a kind have.
struct Paints {
    fill: Option<Hsla>,
    text: Option<Lettering>,
    notes: Vec<Option<Line>>,
    corner: Option<Line>,
}

/// A text of a cell, ready to be painted.
struct Lettering {
    lines: Vec<Line>,
    /// How far down from the top of the cell its middle is.
    middle: f32,
}

/// Pieces that are painted one after the other. A number has one for each digit, see [`is_number`], and
/// every other text is a single one.
struct Line {
    pieces: Vec<Rc<ShapedLine>>,
    width: Pixels,
}

impl Line {
    fn size(&self) -> f32 {
        let piece = self.pieces.first();
        piece.map_or(0.0, |piece| f32::from(piece.font_size))
    }
}

/// Whatever makes a digit look different: its size, whether it's bold, and its colour.
type Digit = (char, u32, bool, [u32; 4]);

struct Pen<'a> {
    origin: Point<Pixels>,
    look: Look,
    palette: &'a Palette,
    /// How high capital letters are, as a multiple of their size.
    cap: f32,
    widths: &'a RefCell<Widths>,
    digits: RefCell<HashMap<Digit, Rc<ShapedLine>>>,
}

fn shape(
    look: &Look,
    text: &str,
    size: f32,
    color: Hsla,
    is_bold: bool,
    window: &Window,
) -> ShapedLine {
    let mut run = look.run(text.len());
    run.color = color;
    if is_bold {
        run.font.weight = FontWeight::BOLD;
    }
    if text.contains('\u{FE0E}') {
        run.font.fallbacks = Some(PLAIN.clone());
    }
    let text = SharedString::from(text.to_owned());
    let system = window.text_system();
    system.shape_line(text, px(size), &[run], None)
}

/// How wide a text is when it's laid out, as a multiple of its size.
fn measure(look: &Look, text: &str, is_bold: bool, window: &Window) -> f32 {
    let line = shape(look, text, REFERENCE, black(), is_bold, window);
    f32::from(line.width()) / REFERENCE
}

/// The same without laying it out, which is nearly right.
fn width(widths: &RefCell<Widths>, look: &Look, text: &str, is_bold: bool, window: &Window) -> f32 {
    // A sign can have a font of its own, and what comes after it can change it.
    if !text.is_ascii() && text.chars().nth(4).is_none() {
        return measure(look, text, is_bold, window);
    }
    let mut widths = widths.borrow_mut();
    let widths = text
        .chars()
        .map(|char| widths.of(char, is_bold, |text| measure(look, text, is_bold, window)));
    widths.sum()
}
impl Pen<'_> {
    fn line(&self, text: &str, size: f32, color: Hsla, is_bold: bool, window: &Window) -> Line {
        let whole = |text: &str| Rc::new(shape(&self.look, text, size, color, is_bold, window));
        let pieces: Vec<Rc<ShapedLine>> = match is_number(text) {
            true => {
                let mut digits = self.digits.borrow_mut();
                let Hsla { h, s, l, a } = color;
                let color = [h, s, l, a].map(f32::to_bits);
                let digits = text.chars().map(|char| {
                    let digit = digits.entry((char, size.to_bits(), is_bold, color));
                    digit
                        .or_insert_with(|| whole(char.encode_utf8(&mut [0; 4])))
                        .clone()
                });
                digits.collect()
            }
            false => vec![whole(text)],
        };
        let width = pieces.iter().map(|piece| piece.width()).sum();
        Line { pieces, width }
    }

    /// How wide a letter is, as a multiple of its size.
    fn wide(&self, char: char, is_bold: bool, window: &Window) -> f32 {
        let mut widths = self.widths.borrow_mut();
        widths.of(char, is_bold, |text| {
            measure(&self.look, text, is_bold, window)
        })
    }

    /// The same for a text.
    fn width(&self, text: &str, is_bold: bool, window: &Window) -> f32 {
        width(self.widths, &self.look, text, is_bold, window)
    }

    /// Paints a line with its middle at this height of the board. `share` is how much of it is to
    /// the left of the place.
    fn write(
        &self,
        line: &Line,
        (x, y): (f32, f32),
        share: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut left = px(x) - line.width * share;
        for piece in &line.pieces {
            // Capital letters and digits are in the middle then.
            let base = px(y) + piece.font_size * (self.cap / 2.0);
            let place = self.origin + point(left, base - piece.ascent);
            let height = piece.ascent + piece.descent;
            let _ = piece.paint(place, height, TextAlign::Left, None, window, cx);
            left += piece.width();
        }
    }

    fn fill(
        &self,
        (left, top, right, bottom): (f32, f32, f32, f32),
        color: Hsla,
        window: &mut Window,
    ) {
        let area = Bounds {
            origin: self.origin + point(px(left), px(top)),
            size: size(px(right - left), px(bottom - top)),
        };
        window.paint_quad(fill(area, color));
    }

    fn color(&self, paint: Paint) -> Hsla {
        match paint {
            Paint::Tone(tone) => self.palette.tone(tone),
            Paint::Color(color) => rgba(color).into(),
        }
    }
}

impl Painting {
    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let palette = &self.shared.palette;
        let look = palette.look(Class::Line);
        let system = window.text_system();
        let font = system.resolve_font(&look.font);
        let cap = f32::from(system.cap_height(font, px(REFERENCE))) / REFERENCE;
        let pen = Pen {
            origin: window.pixel_snap_point(bounds.origin),
            look,
            palette,
            // Not every font says it.
            cap: if (0.4..1.0).contains(&cap) { cap } else { 0.7 },
            widths: &self.shared.boards.widths,
            digits: RefCell::default(),
        };
        // A board can be far higher than the window.
        let seen = window.content_mask().bounds;
        let height = |y: Pixels| f32::from(y - pen.origin.y);
        let rows = self.grid.rows_in(height(seen.top()), height(seen.bottom()));
        let kinds = self.kinds(&rows, &pen, window);
        let mask = Some(ContentMask {
            bounds: bounds.dilate(px(1.0)),
        });
        window.with_content_mask(mask, |window| {
            // In a layer, all rectangles are below all texts.
            window.paint_layer(|window| {
                self.fills(&rows, &pen, &kinds, window);
                self.lines(&rows, &pen, window);
                self.marks(&pen, window);
                self.labels(&rows, &pen, window, cx);
                for row in rows {
                    for column in 0..self.grid.columns {
                        self.text(Place(row, column), &pen, &kinds, window, cx);
                    }
                }
            });
        });
    }

    /// Everything that has to be found out only once for all cells that look alike. `None` for those
    /// that aren't in these rows.
    fn kinds(&self, rows: &Range<u32>, pen: &Pen, window: &Window) -> Vec<Option<Paints>> {
        let mut is_seen = vec![false; self.board.kinds.len()];
        for row in rows.clone() {
            for column in 0..self.grid.columns {
                let kind = self.board.kind(Place(row, column));
                if let Some(is_seen) = kind.and_then(|kind| is_seen.get_mut(kind)) {
                    *is_seen = true;
                }
            }
        }
        let base = f32::from(pen.palette.size);
        let inside = self.grid.inside(Place(0, 0)).size;
        let (width, height) = (f32::from(inside.width), f32::from(inside.height));
        let corner = (height * 0.29).clamp(6.5, base * 0.75);
        let above = |cell: &Cell| match Letters::of(&cell.text) {
            _ if cell.corner.is_empty() => 0.0,
            // It can have more than one line, and the first one would touch the corner.
            Letters::Words => corner * 1.05,
            _ => corner * 0.55,
        };
        let needs = |cell: &Cell| {
            let widths = cell.text.iter();
            let widths = widths.map(|line| pen.width(line, cell.bold, window));
            (!cell.text.is_empty()).then(|| Needs {
                letters: Letters::of(&cell.text),
                lines: cell.text.len(),
                width: widths.fold(0.0, f32::max),
                space: (width, height - above(cell)),
            })
        };
        let needs: Vec<Option<Needs>> = self.board.kinds.iter().map(needs).collect();
        let sizes = sizes(&needs, base);
        let notes = self.note_size(pen, window);

        let kinds = self.board.kinds.iter().zip(needs).zip(sizes);
        let paints = kinds.zip(is_seen).map(|(((cell, needs), size), is_seen)| {
            if !is_seen {
                return None;
            }
            let fill = cell.fill;
            let fill = fill.map(|(paint, strength)| pen.color(paint).opacity(strength));
            let background = pen.palette.background;
            let below = fill.map_or(background, |fill| background.blend(fill));
            let own = cell.color.map(|paint| pen.color(paint));
            let color = own.unwrap_or_else(|| readable(pen.palette.text, below, 7.0));
            let quiet = own.unwrap_or_else(|| readable(pen.palette.muted, below, 3.5));

            let text = needs.map(|needs| {
                let most = ((needs.space.1 / (size * LINE)) as usize).max(1);
                let is_fine = cell.text.len() <= most && needs.width * size <= width * 0.95;
                let wide = |char: char| pen.wide(char, cell.bold, window) * size;
                let lines = match is_fine {
                    true => cell.text.clone(),
                    false => wrap(&cell.text, most, width * 0.95, wide),
                };
                let lines = lines.iter();
                let lines = lines.map(|line| pen.line(line, size, color, cell.bold, window));
                Lettering {
                    lines: lines.collect(),
                    middle: above(cell) + needs.space.1 / 2.0,
                }
            });
            // Smaller than this, they'd be only dots.
            let has_notes = text.is_none() && notes >= 4.0;
            let notes = cell.notes.iter().filter(|_| has_notes).map(|note| {
                let is_there = !note.is_empty();
                is_there.then(|| pen.line(note, notes, quiet, cell.bold, window))
            });
            let has_corner = !cell.corner.is_empty();
            Some(Paints {
                fill,
                notes: notes.collect(),
                text,
                corner: has_corner.then(|| pen.line(&cell.corner, corner, quiet, false, window)),
            })
        });
        paints.collect()
    }

    /// How large notes are, so that all of them fit beside each other.
    fn note_size(&self, pen: &Pen, window: &Window) -> f32 {
        let notes = self.board.kinds.iter().flat_map(|cell| &cell.notes);
        let longest = notes.map(|note| note.chars().count()).max().unwrap_or(0);
        if longest == 0 {
            return 0.0;
        }
        let width = pen.width(&"0".repeat(longest.min(12)), false, window);
        let inside = self.grid.inside(Place(0, 0)).size;
        let by_height = f32::from(inside.height) / 3.0 * 0.86;
        let by_width = f32::from(inside.width) / 3.0 * 0.92 / width.max(0.1);
        let most = f32::from(pen.palette.size) * 0.9;
        by_height.min(by_width).min(most)
    }

    fn fills(&self, rows: &Range<u32>, pen: &Pen, kinds: &[Option<Paints>], window: &mut Window) {
        let grid = &self.grid;
        let fill_of = |row: u32, column: u32| {
            let kind = self.board.kind(Place(row, column))?;
            kinds.get(kind)?.as_ref()?.fill
        };
        if self.board.lines == Lines::Gaps {
            let empty = pen.palette.text.opacity(0.06);
            for row in rows.clone() {
                for column in 0..grid.columns {
                    let area = grid.inside(Place(row, column)) + pen.origin;
                    let color = fill_of(row, column).unwrap_or(empty);
                    window.paint_quad(fill(area, color).corner_radii(self.radius()));
                }
            }
            return;
        }
        for row in rows.clone() {
            let mut column = 0;
            while column < grid.columns {
                let start = column;
                let color = fill_of(row, start);
                while column < grid.columns && fill_of(row, column) == color {
                    column += 1;
                }
                if let Some(color) = color {
                    let (top, bottom) = (grid.y(row), grid.y(row) + grid.cell.1);
                    let right = grid.x(column - 1) + grid.cell.0;
                    pen.fill((grid.x(start), top, right, bottom), color, window);
                }
            }
        }
    }

    /// Of a tile that stands for itself.
    fn radius(&self) -> Pixels {
        let least = self.grid.cell.0.min(self.grid.cell.1);
        px(least * 0.14).min(self.shared.palette.radius)
    }

    fn lines(&self, rows: &Range<u32>, pen: &Pen, window: &mut Window) {
        let grid = &self.grid;
        let (left, top) = (grid.left, grid.top);
        let (right, bottom) = (grid.right(), grid.bottom());
        if grid.line > 0.0 {
            // It can be seen on every colour like that.
            let color = pen.palette.text.opacity(0.17);
            for row in rows.start..=rows.end {
                let y = top + row as f32 * grid.cell.1;
                pen.fill((left, y, right, y + grid.line), color, window);
            }
            for column in 0..=grid.columns {
                let x = left + column as f32 * grid.cell.0;
                pen.fill((x, top, x + grid.line, bottom), color, window);
            }
        }
        let Some((group, columns)) = grid.groups.filter(|_| grid.gap == 0.0) else {
            return;
        };
        let strong = grid.line.max(1.0 / window.scale_factor()) * 2.0;
        let color = pen.palette.background.blend(pen.palette.text.opacity(0.6));
        let ends = |row: &u32| row.is_multiple_of(group) || *row == grid.rows;
        for row in (rows.start..=rows.end).filter(ends) {
            // The last one is inside of the board, too.
            let y = (top + row as f32 * grid.cell.1).min(bottom - strong);
            pen.fill((left, y, right, y + strong), color, window);
        }
        let columns = (0..grid.columns).step_by(columns as usize);
        for column in columns.chain([grid.columns]) {
            let x = (left + column as f32 * grid.cell.0).min(right - strong);
            pen.fill((x, top, x + strong, bottom), color, window);
        }
    }

    /// Where the mouse and the cursor are.
    fn marks(&self, pen: &Pen, window: &mut Window) {
        let radius = match self.board.lines {
            Lines::Gaps => self.radius(),
            _ => Pixels::ZERO,
        };
        if let Some(pointed) = self.pointed {
            let area = self.grid.inside(pointed) + pen.origin;
            let color = pen.palette.text.opacity(0.09);
            window.paint_quad(fill(area, color).corner_radii(radius));
        }
        let mut ring = |area: Bounds<Pixels>, width: f32, color: Hsla| {
            let (none, width) = (transparent_black(), px(width));
            window.paint_quad(quad(area, radius, none, width, color, BorderStyle::Solid));
        };
        if self.is_reached {
            let start = point(px(self.grid.left), px(self.grid.top));
            let end = point(px(self.grid.right()), px(self.grid.bottom()));
            let whole = Bounds::from_corners(pen.origin + start, pen.origin + end);
            ring(whole, 2.0, pen.palette.ring);
        }
        if let Some((cursor, has_keys)) = self.cursor {
            let area = self.grid.inside(cursor) + pen.origin;
            let least = f32::from(area.size.width.min(area.size.height));
            let width = (least / 8.0).clamp(1.0, 2.0);
            // Without the second one, nobody would see it on a cell with the same colour.
            ring(area, width + 1.0, pen.palette.background.opacity(0.55));
            let color = match has_keys {
                true => pen.palette.ring,
                false => pen.palette.muted.opacity(0.8),
            };
            ring(area, width, color);
        }
    }

    fn text(
        &self,
        place: Place,
        pen: &Pen,
        kinds: &[Option<Paints>],
        window: &mut Window,
        cx: &mut App,
    ) {
        let kind = self.board.kind(place).and_then(|kind| kinds.get(kind));
        let Some(kind) = kind.and_then(Option::as_ref) else {
            return;
        };
        let area = self.grid.inside(place);
        let (left, top) = (f32::from(area.origin.x), f32::from(area.origin.y));
        let (width, height) = (f32::from(area.size.width), f32::from(area.size.height));
        if let Some(text) = &kind.text {
            let above = (text.lines.len() - 1) as f32 / 2.0;
            for (number, line) in text.lines.iter().enumerate() {
                let down = (number as f32 - above) * line.size() * LINE;
                let place = (left + width / 2.0, top + text.middle + down);
                pen.write(line, place, 0.5, window, cx);
            }
        }
        for (number, note) in kind.notes.iter().enumerate() {
            let Some(note) = note else { continue };
            let third =
                |length: f32, number: usize| length * (0.03 + 0.94 * (number as f32 + 0.5) / 3.0);
            let place = (
                left + third(width, number % 3),
                top + third(height, number / 3),
            );
            pen.write(note, place, 0.5, window, cx);
        }
        if let Some(corner) = &kind.corner {
            let size = corner.size();
            let place = (left + size * 0.3, top + size * 0.65);
            pen.write(corner, place, 0.0, window, cx);
        }
    }

    fn labels(&self, rows: &Range<u32>, pen: &Pen, window: &mut Window, cx: &mut App) {
        let size = label_size(pen.palette);
        let color = pen.palette.muted;
        let grid = &self.grid;
        let end = grid.left - size * 0.4;
        let mut free = f32::NEG_INFINITY;
        for (row, label) in self.board.row_labels.iter().enumerate() {
            let middle = grid.y(row as u32) + (grid.cell.1 - grid.gap + grid.line) / 2.0;
            // In a low row, a label needs the space of its neighbours.
            if label.is_empty() || middle - size / 2.0 < free {
                continue;
            }
            free = middle + size / 2.0;
            if !rows.contains(&(row as u32)) {
                continue;
            }
            let label = fitting(label, end, |char| pen.wide(char, false, window) * size);
            if let Some(label) = label {
                let label = pen.line(&label, size, color, false, window);
                pen.write(&label, (end, middle), 1.0, window, cx);
            }
        }

        let labels = &self.board.column_labels;
        if labels.is_empty() || rows.start > 0 {
            return;
        }
        let own = grid.cell.0;
        let mut widths = labels.iter();
        let is_narrow = widths.all(|label| pen.width(label, false, window) * size <= own);
        let middle = grid.top / 2.0 - size * 0.08;
        for (column, label) in labels.iter().enumerate() {
            if label.is_empty() {
                continue;
            }
            let start = grid.x(column as u32);
            if is_narrow {
                let place = (start + (own - grid.gap + grid.line) / 2.0, middle);
                let label = pen.line(label, size, color, false, window);
                pen.write(&label, place, 0.5, window, cx);
                continue;
            }
            let mut rest = labels[column + 1..].iter();
            let next = rest.position(|label| !label.is_empty());
            let end = next.map_or(grid.right(), |next| {
                grid.x((column + 1 + next) as u32) - size * 0.3
            });
            let label = fitting(label, end - start, |char| {
                pen.wide(char, false, window) * size
            });
            if let Some(label) = label {
                let label = pen.line(&label, size, color, false, window);
                pen.write(&label, (start, middle), 0.0, window, cx);
            }
        }
    }
}

fn label_size(palette: &Palette) -> f32 {
    f32::from(palette.size) * 0.8
}

/// The space beside and above the cells.
fn label_space(board: &Board, across: f32, shared: &Shared, window: &Window) -> (f32, f32) {
    let size = label_size(&shared.palette);
    let look = shared.palette.look(Class::Line);
    let widths = board.row_labels.iter();
    let widths = widths.map(|label| width(&shared.boards.widths, &look, label, false, window));
    let widest = widths.fold(0.0, f32::max) * size;
    let left = if widest > 0.0 {
        widest + size * 0.4
    } else {
        0.0
    };
    let has_labels = board.column_labels.iter().any(|label| !label.is_empty());
    let top = if has_labels { size * 1.5 } else { 0.0 };
    (left.min(across * 0.4), top)
}

impl RowView {
    /// `number` is the one of the board in its row.
    pub(super) fn board(
        &self,
        board: &Arc<Board>,
        number: usize,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let shared = self.shared().clone();
        let palette = &shared.palette;
        let width = f32::from(width);
        let labels = label_space(board, width, &shared, window);
        let largest = f32::from(palette.size) * LARGEST;
        let grid = Grid::new(board, width, labels, largest, window.scale_factor());

        let is_live = board.control.is_some();
        let controls = shared.controls.as_ref().filter(|_| is_live);
        let cursor = controls.and_then(|controls| controls.cursor(&board.id, cx));
        let has_keys = self.has_keys();
        let spot = board.control.map(Spot::Control);
        let is_reached = has_keys && cursor.is_none() && spot.is_some_and(|spot| self.is_at(spot));
        let pointed = self.pointed(number);
        let painting = Painting {
            board: board.clone(),
            grid,
            shared: shared.clone(),
            cursor: cursor.map(|cursor| (cursor, has_keys)),
            is_reached,
            pointed: pointed.filter(|_| is_live),
        };

        let place = {
            let (board, key) = (board.clone(), self.key());
            move |bounds: Bounds<Pixels>, _: &mut Window, _: &mut App| {
                let placed = Placed {
                    number,
                    board,
                    grid,
                    bounds,
                };
                shared.boards.add(key, placed);
            }
        };
        let paint = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, cx: &mut App| {
            painting.paint(bounds, window, cx);
        };
        div()
            .id(("board", number))
            .role(accesskit::Role::Grid)
            .aria_label(board.name(cursor))
            .flex_none()
            .w(px(grid.right()))
            .h(px(grid.bottom()))
            .child(canvas(place, paint).size_full())
    }
}
