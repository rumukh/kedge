//! Draws the text with everything in it.

use std::{ops::Range, sync::Arc};

use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Context, CursorStyle, DispatchPhase, Element,
    ElementId, ElementInputHandler, Entity, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, ScrollEvent, Style as BoxStyle, UnderlineStyle, Window,
    component::{ActiveTheme as _, Theme, highlighter::HighlightTheme},
    fill, point, px, relative, size,
};

use super::{
    Editor,
    fonts::{CHIP_GAP, CHIP_MARGIN, CHIP_PADDING, Fonts, Glyph},
    icons::{self, Icon},
};
use crate::{
    fragment::Chip,
    images,
    layout::{
        Face, Location, Shaper, Visible,
        row::{Item, What},
    },
    markdown::Style,
};

/// The space around the text. Code blocks go into it.
pub const MARGIN_X: Pixels = px(10.);
pub const MARGIN_Y: Pixels = px(6.);

/// The element with the text.
pub struct Surface(pub Entity<Editor>);

/// What was found out before drawing.
pub struct Shown {
    rows: Vec<Visible<Vec<Glyph>>>,
    /// Where the text is, without the space around it.
    text: Bounds<Pixels>,
    hitbox: Hitbox,
    cursor: Option<Location>,
    drop: Option<Location>,
    /// They show more about the chips under them.
    chips: Vec<AnyElement>,
}

pub struct Palette {
    text: Hsla,
    quiet: Hsla,
    link: Hsla,
    command: Hsla,
    code_background: Hsla,
    chip_background: Hsla,
    chip_text: Hsla,
    quote: Hsla,
    selection: Hsla,
    cursor: Hsla,
    code: Arc<HighlightTheme>,
}

impl Palette {
    pub fn of(theme: &Theme) -> Self {
        Self {
            text: theme.foreground,
            quiet: theme.muted_foreground.opacity(0.75),
            link: theme.link,
            command: theme.blue,
            code_background: theme.muted,
            chip_background: theme.secondary,
            chip_text: theme.secondary_foreground,
            quote: theme.muted_foreground.opacity(0.4),
            selection: theme.selection,
            cursor: theme.caret,
            code: theme.highlight_theme.clone(),
        }
    }

    fn code(&self, kind: sepulkit_highlight::Kind) -> Option<Hsla> {
        self.code.style(kind.name())?.color
    }

    fn color(&self, style: Style) -> Hsla {
        if style.has(Style::MARKUP) {
            self.quiet
        } else if style.has(Style::LINK) {
            self.link
        } else {
            self.text
        }
    }
}

impl Element for Surface {
    type RequestLayoutState = ();
    type PrepaintState = Shown;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = BoxStyle::default();
        style.size.width = relative(1.).into();
        style.flex_grow = 1.;
        let editor = self.0.clone();
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let height = editor.update(cx, |editor, _| editor.height_for(width, window));
            size(width.unwrap_or_default(), known.height.unwrap_or(height))
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Shown {
        self.0
            .update(cx, |editor, cx| editor.prepare(bounds, window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        shown: &mut Shown,
        window: &mut Window,
        cx: &mut App,
    ) {
        let handler = ElementInputHandler::new(bounds, self.0.clone());
        let focus = self.0.read(cx).focus.clone();
        window.handle_input(&focus, handler, cx);
        window.set_cursor_style(CursorStyle::IBeam, &shown.hitbox);
        self.listen_to_mouse(&shown.hitbox, window);
        let mask = Some(gpui_kit::ContentMask { bounds });
        window.with_content_mask(mask, |window| {
            self.0.update(cx, |editor, cx| {
                Painter {
                    editor,
                    shown,
                    bounds,
                    palette: Palette::of(cx.theme()),
                }
                .paint(window, cx);
            });
            for chip in &mut shown.chips {
                chip.paint(window, cx);
            }
        });
    }
}

impl Surface {
    fn listen_to_mouse(&self, hitbox: &Hitbox, window: &mut Window) {
        window.on_mouse_event({
            let (editor, hitbox) = (self.0.clone(), hitbox.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                    editor.update(cx, |editor, cx| editor.mouse_down(event, window, cx));
                }
            }
        });
        window.on_mouse_event({
            let editor = self.0.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                // Also outside of the editor, as long as the button is down.
                if phase == DispatchPhase::Bubble && editor.read(cx).is_dragging {
                    editor.update(cx, |editor, cx| editor.mouse_moved(event, cx));
                }
            }
        });
        window.on_mouse_event({
            let (editor, hitbox) = (self.0.clone(), hitbox.clone());
            move |event: &MouseUpEvent, phase, window, cx| {
                if event.button != MouseButton::Left || phase != DispatchPhase::Bubble {
                    return;
                }
                if editor.read(cx).is_dragging {
                    editor.update(cx, |editor, cx| editor.stop_dragging(cx));
                }
                // That's also what comes when files are dropped.
                if editor.read(cx).is_dropping() {
                    let is_in_front = hitbox.is_hovered_at(event.position, window);
                    editor.update(cx, |editor, cx| editor.drop_files(is_in_front, cx));
                }
            }
        });
        window.on_mouse_event({
            let (editor, hitbox) = (self.0.clone(), hitbox.clone());
            move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                    editor.update(cx, |editor, cx| editor.scroll_wheel(event, cx));
                }
            }
        });
    }
}

impl Editor {
    /// How high the text wants to be. It grows with its rows, but never takes the whole window.
    fn height_for(&mut self, width: Option<Pixels>, window: &Window) -> Pixels {
        let row_height = self.field.shaper().row_height();
        let most = window.viewport_size().height * super::LARGEST_SHARE / row_height;
        let most = (most as usize).max(super::FEWEST_ROWS);
        let rows = width.map_or(0, |width| {
            let width = (width - MARGIN_X * 2.).max(px(1.));
            self.field.count_rows(width.into(), most)
        });
        row_height * rows.max(super::FEWEST_ROWS) as f32 + MARGIN_Y * 2.
    }

    fn prepare(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Shown {
        let text = Bounds {
            origin: window.pixel_snap_point(bounds.origin + point(MARGIN_X, MARGIN_Y)),
            size: size(
                (bounds.size.width - MARGIN_X * 2.).max(px(1.)),
                (bounds.size.height - MARGIN_Y * 2.).max(px(1.)),
            ),
        };
        self.view = Some(text);
        self.apply_scroll_bar();
        let row_height = self.field.shaper().row_height();
        let height = text.size.height / row_height;
        let rows = self.field.show(text.size.width.into(), height);
        self.update_scroll_bar(bounds);

        let mask = Some(gpui_kit::ContentMask { bounds });
        let (hitbox, chips) = window.with_content_mask(mask, |window| {
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            (hitbox, self.chip_details(&rows, text, window, cx))
        });
        let has_cursor = self.is_focused && self.is_cursor_on;
        let cursor = has_cursor.then(|| self.field.locate_cursor().0);
        let drop = self.dropping.as_ref().map(|(_, place)| *place);
        let drop = drop.and_then(|place| {
            let (x, y) = self.point(place)?;
            let hit = self.field.hit(x, y);
            Some(self.field.locate(hit.caret).0)
        });
        self.prepare_list(text, window, cx);
        Shown {
            rows,
            text,
            hitbox,
            cursor,
            drop,
            chips,
        }
    }

    /// Invisible elements over the chips, which show more when the mouse is on them.
    fn chip_details(
        &mut self,
        rows: &[Visible<Vec<Glyph>>],
        text: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let row_height = self.field.shaper().row_height();
        let mut elements = Vec::new();
        self.previews.start_frame();
        for shown in rows {
            for item in &shown.row.items {
                if !matches!(item.what, What::Chip) {
                    continue;
                }
                let start = self.field.document().text().line_start(shown.line);
                let position = start + item.range.start;
                let Some(chip) = self.field.document().chip_at(position).cloned() else {
                    continue;
                };
                let area = size(px(item.width), row_height);
                let origin = text.origin + point(px(item.x), row_height * shown.y);
                let mut element = self.details(position, &chip, area, cx);
                element.prepaint_as_root(origin, area.map(AvailableSpace::Definite), window, cx);
                elements.push(element);
            }
        }
        elements
    }
}

struct Painter<'a> {
    editor: &'a Editor,
    shown: &'a Shown,
    bounds: Bounds<Pixels>,
    palette: Palette,
}

impl Painter<'_> {
    fn paint(&self, window: &mut Window, cx: &App) {
        let radius = cx.theme().radius;
        self.paint_blocks(radius, window);
        for row in &self.shown.rows {
            self.paint_behind(row, radius, window);
        }
        for row in &self.shown.rows {
            self.paint_row(row, window, cx);
        }
        if self.editor.field.document().is_empty() {
            self.paint_placeholder(window);
        }
        if let Some(drop) = self.shown.drop {
            self.paint_cursor(drop, window);
        } else if let Some(cursor) = self.shown.cursor {
            self.paint_cursor(cursor, window);
        }
    }

    /// The upper edge of a row, always between two pixels of the screen.
    fn top(&self, y: f32, window: &Window) -> Pixels {
        let row_height = self.editor.field.shaper().row_height();
        window.pixel_snap(self.shown.text.top() + row_height * y)
    }

    fn row_bounds(
        &self,
        row: &Visible<Vec<Glyph>>,
        x: Range<f32>,
        window: &Window,
    ) -> Bounds<Pixels> {
        let left = self.shown.text.left();
        Bounds::from_corners(
            point(left + px(x.start), self.top(row.y, window)),
            point(left + px(x.end), self.top(row.y + 1., window)),
        )
    }

    /// The backgrounds of code blocks and the bars next to quotes.
    fn paint_blocks(&self, radius: Pixels, window: &mut Window) {
        let document = self.editor.field.document();
        let rows = &self.shown.rows;
        let is_code = |line: usize| document.style(line).kind.is_code();
        let is_quote = |line: usize| document.style(line).quotes > 0;
        // Goes on over the edge if there's more of it outside of the view.
        let goes_on = |line: Option<usize>, is_same: &dyn Fn(usize) -> bool| {
            line.is_some_and(|line| line < document.text().line_count() && is_same(line))
        };
        let blocks = |is_in: &dyn Fn(usize) -> bool| {
            let mut blocks: Vec<Range<Pixels>> = Vec::new();
            let mut last = None;
            for (index, row) in rows.iter().enumerate() {
                if !is_in(row.line) {
                    continue;
                }
                let (top, bottom) = (self.top(row.y, window), self.top(row.y + 1., window));
                match blocks.last_mut() {
                    Some(block) if last == index.checked_sub(1) && last.is_some() => {
                        block.end = bottom;
                    }
                    _ => blocks.push(top..bottom),
                }
                last = Some(index);
            }
            if let (Some(row), Some(block)) = (rows.first(), blocks.first_mut())
                && is_in(row.line)
                && (row.index > 0 || goes_on(row.line.checked_sub(1), is_in))
            {
                block.start = self.bounds.top() - radius;
            }
            if let (Some(row), Some(block)) = (rows.last(), blocks.last_mut())
                && is_in(row.line)
                && block.end > self.shown.text.bottom()
            {
                block.end = self.bounds.bottom() + radius;
            }
            blocks
        };
        let (codes, quotes) = (blocks(&is_code), blocks(&is_quote));
        for block in codes {
            let left = window.pixel_snap(self.bounds.left() + MARGIN_X / 4.);
            let right = window.pixel_snap(self.bounds.right() - MARGIN_X / 4.);
            let area = Bounds::from_corners(point(left, block.start), point(right, block.end));
            let quad = fill(area, self.palette.code_background).corner_radii(radius);
            window.paint_quad(quad);
        }
        for block in quotes {
            let left = window.pixel_snap(self.bounds.left() + px(2.));
            let area = Bounds::from_corners(
                point(left, block.start + px(2.)),
                point(left + px(3.), block.end - px(2.)),
            );
            window.paint_quad(fill(area, self.palette.quote).corner_radii(px(1.5)));
        }
    }

    /// The selection and the backgrounds of code within a line.
    fn paint_behind(&self, shown: &Visible<Vec<Glyph>>, radius: Pixels, window: &mut Window) {
        let document = self.editor.field.document();
        let style = document.style(shown.line);
        let row = &shown.row;
        if !style.kind.is_code() {
            let mut codes: Vec<Range<usize>> = Vec::new();
            for span in &style.spans {
                if !span.style.has(Style::CODE) || span.range.end <= row.range.start {
                    continue;
                }
                if span.range.start >= row.range.end {
                    break;
                }
                match codes.last_mut() {
                    Some(last) if last.end == span.range.start => last.end = span.range.end,
                    _ => codes.push(span.range.clone()),
                }
            }
            for part in codes.iter().flat_map(|code| row.parts(code)) {
                let mut area = self.row_bounds(shown, part.start - 1. ..part.end + 1., window);
                area.origin.y += px(2.);
                area.size.height -= px(4.);
                let quad = fill(area, self.palette.code_background);
                window.paint_quad(quad.corner_radii(radius / 2.));
            }
        }

        let selected = document.selected();
        let start = document.text().line_start(shown.line);
        if selected.is_empty() || selected.end <= start {
            return;
        }
        let inside = selected.start.saturating_sub(start)..selected.end - start;
        let mut parts = row.parts(&inside);
        let end = document.text().line(shown.line).len();
        let is_last = row.range.end == end;
        if is_last && inside.start <= end && inside.end > end {
            // The end of the line is selected as well.
            let width = self.editor.field.shaper().space();
            parts.push(if row.is_rtl {
                row.left - width..row.left
            } else {
                row.right..row.right + width
            });
        }
        let color = if self.editor.is_focused {
            self.palette.selection
        } else {
            self.palette.selection.opacity(0.5)
        };
        for part in parts {
            window.paint_quad(fill(self.row_bounds(shown, part, window), color));
        }
    }

    fn paint_row(&self, shown: &Visible<Vec<Glyph>>, window: &mut Window, cx: &App) {
        let field = &self.editor.field;
        let document = field.document();
        let style = document.style(shown.line);
        let start = document.text().line_start(shown.line);
        let colours = field.colours(shown.line);
        let command = self.command_in(shown.line);
        let baseline = self.top(shown.y, window) + field.shaper().baseline();
        for item in &shown.row.items {
            match &item.what {
                What::Text(run) => {
                    let glyphs = run.glyphs().map_or(&[][..], Vec::as_slice);
                    let origin = point(self.shown.text.left() + px(item.run_x), baseline);
                    let color = |at: usize| {
                        if at < command {
                            return self.palette.command;
                        }
                        let after = colours.partition_point(|span| span.range.end <= at);
                        let code = colours.get(after).filter(|span| span.range.start <= at);
                        if let Some(color) = code.and_then(|span| self.palette.code(span.kind)) {
                            return color;
                        }
                        let after = style.spans.partition_point(|span| span.range.end <= at);
                        let span = style.spans.get(after);
                        let span = span.filter(|span| span.range.start <= at);
                        let style = span.map_or(Style::default(), |span| span.style);
                        self.palette.color(style)
                    };
                    self.paint_glyphs(item, glyphs, origin, color, window);
                }
                What::Chip => {
                    if let Some(chip) = document.chip_at(start + item.range.start) {
                        let edges = item.x..item.x + item.width;
                        self.paint_chip(chip, self.row_bounds(shown, edges, window), window, cx);
                    }
                }
                What::Tab => {}
            }
        }
        self.paint_lines(shown, baseline, window);
    }

    /// How much of a line is a command that the app knows.
    fn command_in(&self, line: usize) -> usize {
        let text = self.editor.field.document().text();
        let before = &text.as_str()[..text.line_start(line)];
        let line = text.line(line);
        let indentation = line.len() - line.trim_start().len();
        if !line[indentation..].starts_with('/') || !before.trim().is_empty() {
            return 0;
        }
        let command = self
            .editor
            .field
            .suggestions()
            .command_len(&line[indentation..]);
        command.map_or(0, |len| indentation + len)
    }

    fn paint_glyphs(
        &self,
        item: &Item<Vec<Glyph>>,
        glyphs: &[Glyph],
        origin: Point<Pixels>,
        color: impl Fn(usize) -> Hsla,
        window: &mut Window,
    ) {
        let size = self.editor.field.shaper().size(item.face);
        for glyph in glyphs {
            let at = item.run_start + glyph.index;
            if !item.range.contains(&at) {
                continue;
            }
            let place = origin + point(glyph.x, glyph.y);
            // A glyph that can't be drawn leaves a gap. That's better than nothing at all.
            let _ = if glyph.is_emoji {
                window.paint_emoji(place, glyph.font, glyph.id, size)
            } else {
                window.paint_glyph(place, glyph.font, glyph.id, size, color(at))
            };
        }
    }

    /// Lines under links and under what an input method is working on, and through deleted text.
    fn paint_lines(&self, shown: &Visible<Vec<Glyph>>, baseline: Pixels, window: &mut Window) {
        let document = self.editor.field.document();
        let row = &shown.row;
        let mut line = |range: &Range<usize>, y: Pixels, color: Hsla| {
            let style = UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            };
            for part in row.parts(range) {
                let x = self.shown.text.left() + px(part.start);
                window.paint_underline(point(x, baseline + y), px(part.end - part.start), &style);
            }
        };
        let size = self.editor.field.shaper().size(Face::default());
        for span in &document.style(shown.line).spans {
            if span.style.has(Style::MARKUP) {
                continue;
            }
            if span.style.has(Style::LINK) {
                line(&span.range, px(2.), self.palette.link.opacity(0.5));
            }
            if span.style.has(Style::STRIKETHROUGH) {
                line(&span.range, -size * 0.3, self.palette.text);
            }
        }
        if let Some(composing) = document.composing() {
            let start = document.text().line_start(shown.line);
            let range = composing.start.saturating_sub(start)..composing.end.saturating_sub(start);
            line(&range, px(3.), self.palette.text);
        }
    }

    fn paint_chip(&self, chip: &Chip, area: Bounds<Pixels>, window: &mut Window, cx: &App) {
        let fonts = self.editor.field.shaper();
        let area = Bounds::from_corners(
            area.origin + point(px(CHIP_MARGIN), px(2.)),
            area.bottom_right() - point(px(CHIP_MARGIN), px(2.)),
        );
        let radius = cx.theme().radius * 0.75;
        window.paint_quad(fill(area, self.palette.chip_background).corner_radii(radius));

        let width = px(Fonts::icon_width(chip));
        let left = area.left() + px(CHIP_PADDING);
        if let Some(preview) = self.editor.previews.of(chip) {
            let height = width * (images::SMALL.1 as f32 / images::SMALL.0 as f32);
            let frame = Bounds {
                origin: point(left, area.top() + (area.size.height - height) / 2.),
                size: size(width, height),
            };
            let radius = (radius * 0.5).into();
            let picture = preview.small.clone();
            let _ = window.paint_image(frame, frame, radius, picture, 0, false);
        } else {
            let icon = match chip {
                Chip::Image(_) => Icon::Image,
                Chip::File(_) => Icon::File,
                Chip::Session(_) => Icon::Session,
                Chip::Pasted(_) => Icon::Pasted,
            };
            let side = px(icons::SIZE);
            let origin = point(
                left + (width - side) / 2.,
                area.top() + (area.size.height - side) / 2.,
            );
            icon.paint(
                Bounds::new(origin, size(side, side)),
                self.palette.quiet,
                window,
                cx,
            );
        }

        let label = fonts.label(chip.label());
        let left = left + width + px(CHIP_GAP);
        let baseline = area.top() - px(2.) + fonts.baseline() - px(0.5);
        let color = if chip.is_loading() {
            self.palette.quiet
        } else {
            self.palette.chip_text
        };
        for glyph in &label.glyphs {
            let place = point(left + glyph.x, window.pixel_snap(baseline) + glyph.y);
            let size = fonts.label_size();
            let _ = if glyph.is_emoji {
                window.paint_emoji(place, glyph.font, glyph.id, size)
            } else {
                window.paint_glyph(place, glyph.font, glyph.id, size, color)
            };
        }
    }

    fn paint_placeholder(&self, window: &mut Window) {
        let fonts = self.editor.field.shaper();
        let label = fonts.shape(&self.editor.placeholder, Face::default(), false);
        let origin = point(
            self.shown.text.left(),
            self.top(0., window) + fonts.baseline(),
        );
        let size = fonts.size(Face::default());
        for glyph in &label.glyphs {
            let place = origin + point(glyph.x, glyph.y);
            let _ = window.paint_glyph(place, glyph.font, glyph.id, size, self.palette.quiet);
        }
    }

    fn paint_cursor(&self, location: Location, window: &mut Window) {
        let Location { line, row, x } = location;
        let rows = &self.shown.rows;
        let Some(shown) = rows.iter().find(|it| (it.line, it.index) == (line, row)) else {
            return;
        };
        let mut area = self.row_bounds(shown, x..x, window);
        area.origin.y += px(2.);
        area.size.height -= px(4.);
        // On the edge between two characters, but never outside of the text.
        area.origin.x = window.pixel_snap(area.origin.x - px(0.5));
        area.size.width = px(1.5);
        window.paint_quad(fill(area, self.palette.cursor));
    }
}

const LIST_WIDTH: Pixels = px(440.);

impl Editor {
    /// The list for `@` and `/`, next to the sign that opened it.
    fn prepare_list(&mut self, text: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // It comes back with the focus.
        let Some(list) = self.field.suggestions().list().filter(|_| self.is_focused) else {
            return;
        };
        if list.items().is_empty() && list.is_waiting() && !self.waits_long {
            return;
        }
        let caret = crate::layout::Caret {
            position: list.start(),
            is_before: true,
        };
        let trigger = list.trigger();
        let (location, y) = self.field.locate(caret);
        let row_height = self.field.shaper().row_height();
        let y = (row_height * y).clamp(px(0.), text.size.height - row_height);
        let sign = Bounds {
            origin: text.origin + point(px(location.x), y),
            size: size(px(1.), row_height),
        };
        let mut element = super::list::element(self, trigger, cx);
        let viewport = window.viewport_size();
        let space = px(8.);
        let width = LIST_WIDTH.min(viewport.width - space * 2.);
        let available = size(
            AvailableSpace::Definite(width),
            AvailableSpace::Definite(viewport.height),
        );
        let area = element.layout_as_root(available, window, cx);
        let above = sign.top() - px(4.) - area.height;
        let below = sign.bottom() + px(4.);
        // Usually the editor is at the bottom of the window, so there's room above it.
        let y = if above >= space || below + area.height > viewport.height - space {
            above.max(space)
        } else {
            below
        };
        let right = (viewport.width - width - space).max(space);
        let x = (sign.left() - px(12.)).clamp(space, right);
        window.defer_draw(element, point(x, y), 1, None);
    }
}
