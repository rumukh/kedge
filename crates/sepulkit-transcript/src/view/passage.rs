//! Texts that can be selected, and where they are on the screen.

use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc};

use gpui_kit::*;

use super::palette::Look;
use crate::{document::Key, select::Place};

/// All texts on the screen, by the rows that they're in.
#[derive(Clone, Default)]
pub struct Texts(Rc<RefCell<HashMap<Key, Vec<Laid>>>>);

struct Laid {
    /// Where it starts in the text of its row, which can have several in a table.
    start: Place,
    layout: TextLayout,
}

impl Texts {
    fn add(&self, start: &Place, layout: &TextLayout) {
        let mut texts = self.0.borrow_mut();
        let texts = texts.entry(start.key).or_default();
        texts.retain(|laid| laid.start.at != start.at);
        texts.push(Laid {
            start: start.clone(),
            layout: layout.clone(),
        });
    }

    /// The row is drawn again, maybe with other texts.
    pub fn forget(&self, key: Key) {
        self.0.borrow_mut().remove(&key);
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.0.borrow_mut().retain(|key, _| is_there(*key));
    }

    /// The middle of the first letter of a text.
    pub fn find(&self, text: &str) -> Option<Point<Pixels>> {
        let texts = self.0.borrow();
        let places = texts.values().flatten().filter_map(|laid| {
            let at = laid.layout.text().find(text)?;
            let place = laid.layout.position_for_index(at)?;
            Some(place + point(px(2.0), laid.layout.line_height() * 0.5))
        });
        places.min_by(|a, b| f32::from(a.y).total_cmp(&f32::from(b.y)))
    }

    /// Where a place in the text of a row is, from the top of its line to the bottom.
    pub fn line_of(&self, key: Key, at: usize) -> Option<Range<Pixels>> {
        let texts = self.0.borrow();
        let mut texts = texts.get(&key)?.iter();
        let (laid, at) = texts.find_map(|laid| {
            let at = at.checked_sub(laid.start.at)?;
            (at <= laid.layout.len()).then_some((laid, at))
        })?;
        let top = laid.layout.position_for_index(at)?.y;
        Some(top..top + laid.layout.line_height())
    }

    /// The place in any text that's nearest to a point.
    pub fn nearest(&self, point: Point<Pixels>) -> Option<Place> {
        let texts = self.0.borrow();
        let distance = |laid: &Laid| {
            let bounds = laid.layout.bounds();
            let beside = |at: Pixels, start: Pixels, end: Pixels| {
                f32::from((start - at).max(at - end).max(Pixels::ZERO))
            };
            let across = beside(point.x, bounds.left(), bounds.right());
            // Texts below each other are told apart before those beside each other.
            beside(point.y, bounds.top(), bounds.bottom()) * 10_000.0 + across
        };
        let mut all = texts.values().flatten();
        let first = all.next()?;
        let laid = all.fold(first, |best, laid| match distance(laid) < distance(best) {
            true => laid,
            false => best,
        });
        Some(laid.place(laid.nearest(point)))
    }

    /// The place of the character at a point, if there's one.
    pub fn exact(&self, point: Point<Pixels>) -> Option<Place> {
        let texts = self.0.borrow();
        let mut all = texts.values().flatten();
        let laid = all.find(|laid| laid.layout.bounds().contains(&point))?;
        let at = laid.layout.index_for_position(point).ok()?;
        Some(laid.place(at))
    }
}

impl Laid {
    fn place(&self, at: usize) -> Place {
        Place {
            at: self.start.at + at,
            ..self.start.clone()
        }
    }

    fn nearest(&self, point: Point<Pixels>) -> usize {
        let bounds = self.layout.bounds();
        if point.y < bounds.top() {
            return 0;
        }
        let height = self.layout.line_height();
        let (mut start, mut top) = (0, bounds.top());
        for line in self.layout.line_layouts() {
            let bottom = top + line.size(height).height;
            if point.y < bottom {
                let inside = point - gpui_kit::point(bounds.left(), top);
                let at = line.closest_index_for_position(inside, height);
                // Beside a line, it's the start or the end of that.
                return start + at.unwrap_or_else(|nearest| nearest);
            }
            start += line.len() + 1;
            top = bottom;
        }
        self.layout.len()
    }
}

/// What's beside each line of a text, for example its number.
pub struct Gutter {
    pub lines: Vec<GutterLine>,
    pub look: Look,
    /// The space between the gutter and the box around everything.
    pub padding: Pixels,
    /// The next row belongs to the same box, so nothing may be left out between the two.
    pub goes_on: bool,
}

pub struct GutterLine {
    pub label: SharedString,
    /// The colour behind the whole line.
    pub color: Option<Hsla>,
}

/// A text of a row.
pub struct Passage {
    text: StyledText,
    /// The same, for screen readers.
    spoken: SharedString,
    start: Place,
    texts: Texts,
    /// Parts of the text with a colour behind them. Later ones cover earlier ones.
    marked: Vec<(Range<usize>, Hsla)>,
    /// Code in a sentence, and the colour behind it.
    chips: (Vec<Range<usize>>, Hsla),
    gutter: Option<(Gutter, Pixels)>,
    wraps: Option<Wraps>,
    /// If it's a single line that may be too long: how the sign for what's missing looks.
    cut: Option<Look>,
    /// Then its beginning is missing, and not its end.
    keeps_end: bool,
    beside: Option<Look>,
    /// How much lower it is than GPUI would put it.
    shift: Pixels,
}

/// How it's visible that a line of code goes on in the next row of the screen. Otherwise, what's
/// there could look like a line of its own, although it's the rest of a comment, for example.
#[derive(Clone, Copy)]
pub struct Wraps {
    pub color: Hsla,
    /// How far to the left of the text it is.
    pub distance: Pixels,
    /// The first line of the text has started in the text before.
    pub continues: bool,
}

impl Passage {
    /// `start` is where it starts in the text of its row.
    pub fn new(
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        start: Place,
        texts: &Texts,
    ) -> Self {
        let text = text.into();
        Self {
            text: StyledText::new(text.clone()).with_runs(runs),
            spoken: text,
            start,
            texts: texts.clone(),
            marked: Vec::new(),
            chips: (Vec::new(), transparent_black()),
            gutter: None,
            wraps: None,
            cut: None,
            keeps_end: false,
            beside: None,
            shift: Pixels::ZERO,
        }
    }

    /// None of it has the font of the texts beside it, which look like this. GPUI puts the font
    /// into the middle of the line, so the letters wouldn't be at the same height as these.
    pub fn level_with(mut self, look: Look) -> Self {
        self.beside = Some(look);
        self
    }

    /// It has only one line. If that doesn't fit, it ends with `…`. GPUI can do that, too, but
    /// not for a text with several fonts.
    pub fn in_one_line(mut self, sign: Look) -> Self {
        self.cut = Some(sign);
        self
    }

    /// The same, but it starts with `…`.
    pub fn in_one_line_to_its_end(mut self, sign: Look) -> Self {
        self.keeps_end = true;
        self.in_one_line(sign)
    }

    pub fn with_chips(mut self, chips: Vec<Range<usize>>, color: Hsla) -> Self {
        self.chips = (chips, color);
        self
    }

    pub fn with_wraps(mut self, wraps: Wraps) -> Self {
        self.wraps = Some(wraps);
        self
    }

    /// The gutter is this wide, and it's to the left of the text.
    pub fn with_gutter(mut self, gutter: Gutter, width: Pixels) -> Self {
        self.gutter = Some((gutter, width));
        self
    }

    /// Puts a colour behind a part of it. The range is in the text of the row.
    pub fn mark(mut self, range: Option<Range<usize>>, color: Hsla) -> Self {
        if let Some(range) = range {
            let start = range.start.saturating_sub(self.start.at);
            let end = range.end.saturating_sub(self.start.at);
            if start < end {
                self.marked.push((start..end, color));
            }
        }
        self
    }
}

/// How much of a line has no space, if it starts at this place.
fn too_much(layout: &TextLayout, left: Pixels, window: &Window) -> Option<Pixels> {
    let space = window.content_mask().bounds.right() - left;
    let line = layout.line_layouts().into_iter().next()?;
    let rest = line.unwrapped_layout.width - space;
    // Rounding can make a difference of less than a pixel.
    (rest > px(1.0)).then_some(rest)
}

/// Where a line ends that's too long, so that there's space for the sign that says so. If it keeps its end, that's
/// where it starts, and it's already as far to the left as it has to be.
fn find_cut(
    look: &Look,
    keeps_end: bool,
    layout: &TextLayout,
    window: &Window,
) -> Option<(Pixels, ShapedLine)> {
    let (left, visible) = (layout.bounds().left(), window.content_mask().bounds);
    let line = layout.line_layouts().into_iter().next()?;
    let line = &line.unwrapped_layout;
    let run = look.run("…".len());
    let text = window.text_system();
    let sign = text.shape_line("…".into(), look.size, &[run], None);
    let place = if keeps_end {
        let hidden = visible.left() - left;
        if hidden <= px(1.0) {
            return None;
        }
        let start = hidden + sign.width;
        let text = layout.text();
        let mut starts = text.char_indices().map(|(at, _)| line.x_for_index(at));
        starts.find(|at| *at >= start).unwrap_or(line.width)
    } else {
        too_much(layout, left, window)?;
        let last = visible.right() - left - sign.width;
        line.x_for_index(line.index_for_x(last.max(Pixels::ZERO)).unwrap_or(0))
    };
    Some((left + place, sign))
}

/// Paints a small hook beside every row of the screen that isn't the start of a line.
fn paint_wraps(wraps: Wraps, layout: &TextLayout, window: &mut Window) {
    let (bounds, height) = (layout.bounds(), layout.line_height());
    let left = window.pixel_snap(bounds.left() - wraps.distance);
    let (size, thin) = (height * 0.25, px(1.0));
    let mut top = bounds.top();
    for (index, line) in layout.line_layouts().iter().enumerate() {
        let is_start = index > 0 || !wraps.continues;
        for row in usize::from(is_start)..=line.wrap_boundaries().len() {
            let top = window.pixel_snap(top + height * (row as f32 + 0.3));
            let mut paint = |top: Pixels, width: Pixels, height: Pixels| {
                let area = Bounds {
                    origin: point(left, top),
                    size: gpui_kit::size(width, height),
                };
                window.paint_quad(fill(area, wraps.color));
            };
            paint(top, thin, size);
            paint(top + size, size, thin);
        }
        top += line.size(height).height;
    }
}

fn paint_gutter(
    gutter: &Gutter,
    width: Pixels,
    layout: &TextLayout,
    window: &mut Window,
    cx: &mut App,
) {
    let (bounds, height) = (layout.bounds(), layout.line_height());
    let left = bounds.left() - width;
    let mut top = bounds.top();
    let count = gutter.lines.len();
    for (index, (line, beside)) in layout.line_layouts().iter().zip(&gutter.lines).enumerate() {
        // A long line has several rows on the screen.
        let line_height = line.size(height).height;
        if let Some(color) = beside.color {
            let bottom = match gutter.goes_on && index + 1 == count {
                true => window.content_mask().bounds.bottom(),
                false => window.pixel_snap(top + line_height),
            };
            let origin = point(left - gutter.padding, window.pixel_snap(top));
            let width = bounds.right() - left + gutter.padding * 2.0;
            let area = Bounds {
                origin,
                size: size(width, bottom - origin.y),
            };
            window.paint_quad(fill(area, color));
        }
        let look = &gutter.look;
        let run = look.run(beside.label.len());
        let text = window.text_system();
        let label = text.shape_line(beside.label.clone(), look.size, &[run], None);
        let _ = label.paint(point(left, top), height, TextAlign::Left, None, window, cx);
        top += line_height;
    }
}

/// The area behind a part of a text, line by line.
fn areas(layout: &TextLayout, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let bounds = layout.bounds();
    let height = layout.line_height();
    let mut areas = Vec::new();
    let (mut start, mut top) = (0, bounds.top());
    for line in layout.line_layouts() {
        let end = start + line.len();
        let breaks = line.wrap_boundaries().iter().map(|at| {
            let glyphs = &line.runs()[at.run_ix].glyphs;
            glyphs
                .get(at.glyph_ix)
                .map_or(line.len(), |glyph| glyph.index)
        });
        let mut from = 0;
        for to in breaks.chain([line.len()]) {
            let part = range.start.max(start + from)..range.end.min(start + to);
            let x = |at: usize| line.unwrapped_layout.x_for_index(at - start);
            let has_text = part.start < part.end;
            // An end of a line is visible, too, because it's copied.
            let has_end = to == line.len() && range.start <= end && range.end > end;
            if has_text || has_end {
                let left = if has_text {
                    x(part.start) - x(start + from)
                } else {
                    x(end) - x(start + from)
                };
                let mut right = if has_text {
                    x(part.end) - x(start + from)
                } else {
                    left
                };
                if has_end {
                    right += height * 0.25;
                }
                areas.push(Bounds {
                    origin: point(bounds.left() + left, top),
                    size: size(right - left, height),
                });
            }
            from = to;
            top += height;
        }
        start = end + 1;
    }
    areas
}

impl Element for Passage {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(("text", self.start.at).into())
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(Role::Label)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_value(self.spoken.to_string());
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.shift = self.shift(window);
        let layout = self.text.layout();
        let rest = too_much(layout, bounds.left(), window).filter(|_| self.keeps_end);
        let bounds = bounds + point(-rest.unwrap_or_default(), self.shift);
        self.text
            .prepaint(id, inspector, bounds, &mut (), window, cx);
        self.texts.add(&self.start, self.text.layout());
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.text.layout();
        if let Some((gutter, width)) = &self.gutter {
            paint_gutter(gutter, *width, layout, window, cx);
        }
        if let Some(wraps) = self.wraps {
            paint_wraps(wraps, layout, window);
        }
        let cut = self.cut.as_ref();
        let cut = cut.and_then(|look| find_cut(look, self.keeps_end, layout, window));
        let mask = cut.map(|(cut, sign)| {
            let (top, height) = (layout.bounds().top(), layout.line_height());
            let visible = window.content_mask().bounds;
            let (place, left, right) = match self.keeps_end {
                true => (cut - sign.width, cut, visible.right()),
                false => (cut, visible.left(), cut),
            };
            // It stands for everything that's marked in the rest of the line.
            let is_hidden = |range| {
                let mut areas = self.areas(range);
                areas.any(|area| area.left() < left - px(1.0) || area.right() > right + px(1.0))
            };
            let mark = self.marked.iter().rfind(|(range, _)| is_hidden(range));
            if let Some((_, color)) = mark {
                let area = Bounds::new(point(place, top), size(sign.width, height));
                window.paint_quad(fill(area, *color));
            }
            let _ = sign.paint(point(place, top), height, TextAlign::Left, None, window, cx);
            let origin = point(left, visible.top());
            ContentMask {
                bounds: Bounds::new(origin, size(right - left, visible.size.height)),
            }
        });
        window.with_content_mask(mask, |window| self.paint_text(window, cx));
    }
}

impl Passage {
    /// See [`Self::level_with`].
    fn shift(&self, window: &Window) -> Pixels {
        let lines = self.text.layout().line_layouts();
        let (Some(look), Some(line)) = (&self.beside, lines.first()) else {
            return Pixels::ZERO;
        };
        let text = window.text_system();
        let other = text.shape_line("x".into(), look.size, &[look.run(1)], None);
        // From the middle of a line, its letters go down this far.
        let below = |ascent: Pixels, descent: Pixels| (ascent - descent) * 0.5;
        below(other.ascent, other.descent) - below(line.ascent(), line.descent())
    }

    /// The area behind a part of it, line by line.
    fn areas(&self, range: &Range<usize>) -> impl Iterator<Item = Bounds<Pixels>> {
        let up = point(px(0.0), -self.shift);
        let areas = areas(self.text.layout(), range).into_iter();
        areas.map(move |area| area + up)
    }

    fn paint_text(&self, window: &mut Window, cx: &mut App) {
        let layout = self.text.layout();
        // Painting only fails if the text wasn't laid out before.
        let _ = layout.paint_background(window, cx);
        let (chips, color) = &self.chips;
        for area in chips.iter().flat_map(|chip| self.areas(chip)) {
            // A bit lower than the line, so that it doesn't touch the next one.
            let edges = Edges {
                top: area.size.height * -0.1,
                bottom: area.size.height * -0.1,
                left: px(2.0),
                right: px(2.0),
            };
            window.paint_quad(fill(area.extend(edges), *color).corner_radii(px(4.0)));
        }
        for (range, color) in &self.marked {
            for area in self.areas(range) {
                window.paint_quad(fill(area, *color));
            }
        }
        let _ = layout.paint_foreground(window, cx);
    }
}
