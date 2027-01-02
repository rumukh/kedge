//! How it looks what extensions draw.
//!
//! The parts only say what they are, so everything looks as it does elsewhere in the app and fits
//! every theme. Only a [`Drawing`] can have colours of its own.

use std::sync::Arc;

use gpui_kit::{prelude::*, *};
use sepulkit_link::extensions::Place as Cell;

use super::{
    palette::{Class, Look, Palette},
    row::{RowView, sized, widths},
};
use crate::{
    document::{Gap, Key},
    markdown::{Alignment, Column},
    parts::{Align, Drawing, Entry, Form, Node, Paint, Part, Picture, Shape, Style, Tone, View},
    spot::Spot,
};

/// Whoever has rows with something that the user can touch. It draws that, and hears about what
/// happens with it. Without this, everything is only there to look at.
pub trait Controls {
    fn show(&self, control: Control, window: &mut Window, cx: &mut App) -> AnyElement;

    /// The keyboard has reached it. A field takes the focus then.
    fn reach(&self, control: &Part, window: &mut Window, cx: &mut App);

    /// The user presses it with the keyboard.
    fn press(&self, control: &Part, window: &mut Window, cx: &mut App);

    /// The user chooses a row of a list.
    fn choose(&self, entry: &Entry, window: &mut Window, cx: &mut App);

    /// The cell of a board with the cursor.
    fn cursor(&self, _board: &str, _: &App) -> Option<Cell> {
        None
    }

    /// Whether the keys go to this board after a click on it.
    fn leads(&self, _board: &str, _: &App) -> bool {
        true
    }

    /// The user goes to a cell with the mouse.
    fn go_to(&self, _board: &str, _: Cell, _: &mut Window, _: &mut App) {}

    /// The user has clicked on it, maybe with the right button.
    fn click(&self, _board: &str, _: Cell, _is_right: bool, _: &mut Window, _: &mut App) {}

    /// Whether keys can do more in here than going from one of these to the next.
    fn hears_keys(&self, _: &App) -> bool {
        false
    }

    /// What a key would do. `board` is the one that the keyboard has reached.
    fn meaning(&self, _: &Keystroke, _board: Option<&str>, _: &App) -> Meaning {
        Meaning::Nothing
    }

    /// Does it.
    fn key(&self, _: &KeyDownEvent, _board: Option<&str>, _: &mut Window, _: &mut App) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meaning {
    /// It's about a cell of a board.
    Board,
    /// The extension wants to know about it.
    Extension,
    Nothing,
}

/// A button, a checkbox, a choice or a field.
pub struct Control<'a> {
    pub part: &'a Part,
    pub row: Key,
    /// The keyboard has reached it.
    pub is_current: bool,
    /// There's something beside it, so it should need little space.
    pub is_beside: bool,
}

/// Where something is drawn.
#[derive(Clone, Copy)]
struct Place<'a> {
    view: &'a View,
    /// How much space there is. It's only right for pictures and tables, and an estimate for others.
    width: Pixels,
    is_beside: bool,
}

impl RowView {
    pub(super) fn view(
        &self,
        view: &View,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let place = Place {
            view,
            width,
            is_beside: false,
        };
        let root = self.node(&view.root, place, window, cx);
        div().w_full().flex().flex_col().child(root)
    }

    fn node(&self, node: &Node, place: Place, window: &mut Window, cx: &mut App) -> AnyElement {
        let palette = self.palette();
        match node {
            Node::Column { gap, children } => {
                let children = children.iter();
                let children: Vec<AnyElement> = children
                    .map(|child| self.node(child, place, window, cx))
                    .collect();
                let column = div().w_full().flex().flex_col().gap(palette.gap(*gap));
                column.children(children).into_any_element()
            }
            Node::Row { gap, children } => self.beside(*gap, children, place, window, cx),
            Node::Spacer => div().into_any_element(),
            Node::Text { text, tone, style } => {
                let text = &place.view.texts()[*text];
                let look = part_look(palette, *style, *tone);
                let passage = self.passage(&text.rich, text.start, &look);
                let text = sized(&look).min_w_0().cursor_text().child(passage);
                text.into_any_element()
            }
            Node::Block { gap, block, start } => {
                let space = palette.gap(*gap);
                self.block(block, *start, false, space, place.width, None)
                    .into_any_element()
            }
            Node::Code { text } => {
                let text = &place.view.texts()[*text];
                let code = self.code(&text.rich, text.start, false);
                self.code_box(code, None, true, true).into_any_element()
            }
            Node::Diff { piece, start } => {
                let changes = self.diff(piece, *start, true);
                self.boxed(true, true).child(changes).into_any_element()
            }
            Node::Picture { picture, label } => {
                show_picture(picture, label, place.width).into_any_element()
            }
            Node::Drawing(drawing) => self.drawing(drawing, place.width).into_any_element(),
            Node::Board(number) => {
                let board = &place.view.boards[*number];
                self.board(board, *number, place.width, window, cx)
                    .into_any_element()
            }
            Node::Control(control) => {
                let Some(controls) = &self.shared().controls else {
                    return div().into_any_element();
                };
                let control = Control {
                    part: &place.view.controls[*control],
                    row: self.key(),
                    is_current: self.is_at(Spot::Control(*control)),
                    is_beside: place.is_beside,
                };
                let takes_keys =
                    controls.hears_keys(cx) && !matches!(control.part, Part::Input { .. });
                let control = controls.show(control, window, cx);
                let transcript = self.shared().transcript.clone();
                div()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        if takes_keys {
                            // Whoever clicks in here goes on with a key in here.
                            let _ = transcript.update(cx, |it, cx| it.take_keys(window, cx));
                        }
                        // Otherwise, a selection would start here.
                        cx.stop_propagation();
                    })
                    .child(control)
                    .into_any_element()
            }
            Node::Cells {
                columns,
                cells,
                is_head,
            } => self
                .cells(columns, cells, *is_head, place, window, cx)
                .into_any_element(),
            Node::Entry { entry, inside } => {
                let spot = Spot::Entry(*entry);
                let margin = palette.space(0.4);
                let place = Place {
                    width: place.width - margin * 2.0,
                    ..place
                };
                div()
                    .id(("entry", *entry))
                    .role(accesskit::Role::ListItem)
                    .aria_label(place.view.name(inside))
                    .w_full()
                    .px(margin)
                    .py(palette.space(0.15))
                    .rounded(palette.radius)
                    .border_1()
                    .border_color(self.ring(spot))
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.hover))
                    .on_click(self.act(spot))
                    .child(self.node(inside, place, window, cx))
                    .into_any_element()
            }
            Node::Missing => {
                let line = palette.look(Class::Line).line;
                let bar = div()
                    .w(relative(0.5))
                    .h(palette.space(0.5))
                    .rounded_full()
                    .bg(palette.surface);
                div()
                    .h(line)
                    .flex()
                    .items_center()
                    .child(bar)
                    .into_any_element()
            }
        }
    }

    /// Parts side by side.
    fn beside(
        &self,
        gap: Gap,
        children: &[Node],
        place: Place,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let palette = self.palette();
        let large = children.iter().filter(|child| is_large(child)).count();
        let place = Place {
            width: place.width / large.max(1) as f32,
            is_beside: true,
            ..place
        };
        let is_control = |child: &Node| matches!(child, Node::Control(_) | Node::Spacer);
        // Several buttons can go on in the next line. A text would rather have more lines itself.
        let wraps = children.iter().all(is_control);
        let mut elements = Vec::with_capacity(children.len());
        for child in children {
            let around = match child {
                Node::Spacer => div().flex_1(),
                Node::Column { .. }
                | Node::Block { .. }
                | Node::Code { .. }
                | Node::Diff { .. } => div().flex_1().min_w_0(),
                Node::Control(control) => match &place.view.controls[*control] {
                    Part::Input { .. } => div().flex_1().min_w(palette.space(6.0)),
                    Part::Checkbox { .. } => div().min_w_0(),
                    _ => div().flex_none().max_w_full(),
                },
                _ => div().min_w_0(),
            };
            elements.push(around.child(self.node(child, place, window, cx)));
        }
        let row = div()
            .w_full()
            .flex()
            .gap(palette.gap(gap))
            .when(wraps, Styled::flex_wrap);
        let row = match large {
            0 => row.items_center(),
            _ => row.items_start(),
        };
        row.children(elements).into_any_element()
    }

    fn cells(
        &self,
        columns: &Arc<[Column]>,
        cells: &[Option<Node>],
        is_head: bool,
        place: Place,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let palette = self.palette();
        let padding = palette.space(0.4);
        let size = palette.size * self.shared().breadth;
        let mut widths = widths(columns, place.width, size, padding * 2.0);
        // In a panel, a table is as wide as everything else. The column with the longest text
        // gets what's left.
        let used = widths.iter().fold(Pixels::ZERO, |sum, width| sum + *width);
        let largest = (0..widths.len())
            .max_by(|one, other| columns[*one].most.total_cmp(&columns[*other].most));
        if let Some(largest) = largest.filter(|_| self.shared().controls.is_some())
            && used < place.width
        {
            widths[largest] += place.width - used;
        }
        let mut elements = Vec::with_capacity(cells.len());
        for (index, cell) in cells.iter().enumerate() {
            let width = *widths.get(index).unwrap_or(&Pixels::ZERO);
            let around = div()
                .w(width)
                .flex_none()
                .px(padding)
                .py(palette.space(0.2))
                .flex()
                .items_center();
            let around = match columns.get(index).map(|column| column.alignment) {
                Some(Alignment::Center) => around.justify_center(),
                Some(Alignment::Right) => around.justify_end(),
                _ => around,
            };
            let place = Place {
                width: (width - padding * 2.0).max(px(1.0)),
                is_beside: true,
                ..place
            };
            let cell = cell.as_ref();
            let cell = cell.map(|cell| self.node(cell, place, window, cx));
            elements.push(around.children(cell));
        }
        let border = if is_head { 1.0 } else { 0.6 };
        div()
            .w_full()
            .flex()
            .border_b_1()
            .border_color(palette.border.opacity(border))
            .children(elements)
    }

    fn drawing(&self, drawing: &Arc<Drawing>, width: Pixels) -> impl IntoElement + use<> {
        let factor = (f32::from(width) / drawing.width).clamp(0.01, 1.0);
        let (shown, shared) = (drawing.clone(), self.shared().clone());
        let paint = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, cx: &mut App| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                for shape in &shown.shapes {
                    paint_shape(shape, bounds.origin, factor, &shared.palette, window, cx);
                }
            });
        };
        div()
            .id(("drawing", Arc::as_ptr(drawing) as usize))
            .role(accesskit::Role::Image)
            .aria_label(drawing.label.clone())
            .flex_none()
            .w(px(drawing.width * factor))
            .h(px(drawing.height * factor))
            .child(canvas(|_, _, _| (), paint).size_full())
    }
}

/// Whether the things beside it start at its top, and aren't in the middle.
fn is_large(node: &Node) -> bool {
    match node {
        Node::Column { .. }
        | Node::Block { .. }
        | Node::Code { .. }
        | Node::Diff { .. }
        | Node::Picture { .. }
        | Node::Board(_)
        | Node::Drawing(_) => true,
        Node::Entry { inside, .. } => is_large(inside),
        _ => false,
    }
}

fn part_look(palette: &Palette, style: Style, tone: Tone) -> Look {
    let look = palette.look(match style {
        Style::Body => Class::Line,
        Style::Heading => Class::Heading(3),
        Style::Small => Class::Small,
        Style::Code => Class::Code,
    });
    Look {
        color: palette.tone(tone),
        ..look
    }
}

fn show_picture(picture: &Arc<Picture>, label: &str, width: Pixels) -> impl IntoElement + use<> {
    let factor = (f32::from(width) / picture.width).clamp(0.01, 1.0);
    let (width, height) = (px(picture.width * factor), px(picture.height * factor));
    div()
        .id(("picture", Arc::as_ptr(picture) as usize))
        .role(accesskit::Role::Image)
        .aria_label(label.to_owned())
        .flex_none()
        .w(width)
        .h(height)
        .child(img(picture.image.clone()).w(width).h(height))
}

/// `factor` makes everything smaller if there's too little space.
fn paint_shape(
    shape: &Shape,
    origin: Point<Pixels>,
    factor: f32,
    palette: &Palette,
    window: &mut Window,
    cx: &mut App,
) {
    let place = |x: f32, y: f32| origin + point(px(x * factor), px(y * factor));
    let color = |paint: Paint| match paint {
        Paint::Tone(tone) => palette.tone(tone),
        Paint::Color(color) => rgba(color).into(),
    };
    let filled = shape.fill.map(color);
    let stroke = shape
        .stroke
        .map(|(paint, width)| (color(paint), px(width * factor)))
        .filter(|(_, width)| *width > Pixels::ZERO);
    let mut paint_box = |bounds: Bounds<Pixels>, radius: Pixels| {
        // The line is on the edge, and not inside of it.
        let (color, width) = stroke.unwrap_or((transparent_black(), Pixels::ZERO));
        let bounds = bounds.dilate(width / 2.0);
        let most = bounds.size.width.min(bounds.size.height) / 2.0;
        window.paint_quad(quad(
            bounds,
            (radius + width / 2.0).min(most),
            filled.unwrap_or(transparent_black()),
            width.min(most),
            color,
            BorderStyle::Solid,
        ));
    };
    match &shape.form {
        Form::Rectangle {
            x,
            y,
            width,
            height,
            radius,
        } => {
            let size = size(px(width * factor), px(height * factor));
            let origin = place(*x, *y);
            paint_box(Bounds { origin, size }, px(radius * factor));
        }
        Form::Circle { x, y, radius } => {
            let side = px(radius * factor * 2.0);
            let origin = place(x - radius, y - radius);
            let size = size(side, side);
            paint_box(Bounds { origin, size }, side / 2.0);
        }
        Form::Line { points, is_closed } => {
            let points: Vec<Point<Pixels>> = points.iter().map(|(x, y)| place(*x, *y)).collect();
            if points.len() < 2 {
                return;
            }
            let mut paint = |mut path: PathBuilder, is_closed: bool, color: Hsla| {
                path.add_polygon(&points, is_closed);
                // It only fails if there's nothing to see.
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            if let Some(color) = filled {
                paint(PathBuilder::fill(), true, color);
            }
            if let Some((color, width)) = stroke {
                let options = StrokeOptions {
                    line_width: width.into(),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..StrokeOptions::default()
                };
                let path = PathBuilder::stroke(width).with_style(PathStyle::Stroke(options));
                paint(path, *is_closed, color);
            }
        }
        Form::Text {
            x,
            y,
            text,
            size,
            align,
        } => {
            let look = Look {
                color: filled
                    .or(stroke.map(|(color, _)| color))
                    .unwrap_or(palette.text),
                size: px((size * factor).max(1.0)),
                ..palette.look(Class::Line)
            };
            let run = look.run(text.len());
            let system = window.text_system();
            let line = system.shape_line(text.clone().into(), look.size, &[run], None);
            let left = match align {
                Align::Left => Pixels::ZERO,
                Align::Center => line.width / 2.0,
                Align::Right => line.width,
            };
            let origin = place(*x, *y) - point(left, line.ascent);
            let height = line.ascent + line.descent;
            let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
        }
    }
}
