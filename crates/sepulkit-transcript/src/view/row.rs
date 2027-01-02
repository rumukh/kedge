//! How a row looks. Each one is a view of its own, so GPUI can use its picture again for as long as
//! nothing in it changes.

use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc};

use gpui_kit::{
    base::TestSupportExt as _,
    component::{
        Disableable, Selectable, Sizable,
        button::{Button, ButtonVariants},
        tooltip::Tooltip,
    },
    prelude::*,
    *,
};
use jiff::{Timestamp, tz::TimeZone};
use sepulkit_link::{
    changes,
    extensions::{Place as Cell, PrivilegeKind},
};

use super::{
    Scope, Transcript,
    board::Boards,
    find::Ranges,
    icon::Icon,
    palette::{Class, Look, Palette},
    parts::Controls,
    passage::{Gutter, GutterLine, Passage, Texts, Wraps},
};
use crate::{
    call::{Detail, Known, Role, Status, Tool},
    diff::{self, Change},
    document::{
        Choice, Content, Drawn, End, Failure, Footer, Frame, Key, Line, Note, Older, Prompt,
        Question, Row, Time, Tone, Way, What, Working,
    },
    guard::Ready,
    markdown::{Alignment, Block, Column, Kind, Marker, Nest, Table},
    recording::Heard,
    rich::Rich,
    select::Place,
    spot::Spot,
    undo::{self, Edge, Offer},
    words,
};

/// What all rows have in common.
pub struct Shared {
    pub palette: Palette,
    /// See [`Palette::breadth`]. Measuring takes a moment.
    pub breadth: f32,
    pub texts: Texts,
    pub boards: Boards,
    /// Where the rows of questions are.
    places: RefCell<HashMap<Key, Hitbox>>,
    pub transcript: WeakEntity<Transcript>,
    /// Only if the user can do something with what an extension has drawn.
    pub controls: Option<Rc<dyn Controls>>,
    zone: TimeZone,
}

impl Shared {
    pub fn new(controls: Option<Rc<dyn Controls>>, cx: &Context<Transcript>) -> Rc<Self> {
        let palette = Palette::new(cx);
        Rc::new(Self {
            breadth: palette.breadth(cx),
            palette,
            texts: Texts::default(),
            boards: Boards::default(),
            places: RefCell::default(),
            transcript: cx.weak_entity(),
            controls,
            zone: TimeZone::system(),
        })
    }

    /// Only these rows are still on the screen.
    pub fn keep(&self, is_there: impl Fn(Key) -> bool) {
        self.texts.keep(&is_there);
        self.boards.keep(&is_there);
        self.places.borrow_mut().retain(|key, _| is_there(*key));
    }

    /// Whether something else was above a part of a question's row in the last picture, such as a
    /// menu, or the transcript wasn't in there.
    pub fn was_covered(&self, row: Key, part: Range<f32>, window: &Window) -> bool {
        let places = self.places.borrow();
        let Some(place) = places.get(&row) else {
            return true;
        };
        // At the very edge, it could already be the next one.
        let start = place.bounds.origin + point(px(1.0), px(part.start + 1.0));
        let width = (f32::from(place.bounds.size.width) - 2.0).max(0.0);
        let height = (part.end - part.start - 2.0).max(0.0);
        let steps = |length: f32| (length / NARROW).ceil().max(1.0) as usize;
        let (columns, lines) = (steps(width), steps(height));
        let mut points = (0..=lines).flat_map(|line| {
            let top = height * line as f32 / lines as f32;
            (0..=columns).map(move |column| {
                let left = width * column as f32 / columns as f32;
                start + point(px(left), px(top))
            })
        });
        !points.all(|point| place.is_hovered_at(point, window))
    }

    /// The same for the buttons of a question.
    pub fn were_buttons_covered(&self, question: Key, window: &Window) -> bool {
        let height = {
            let places = self.places.borrow();
            let place = places.get(&question);
            place.map_or(0.0, |place| f32::from(place.bounds.size.height))
        };
        self.was_covered(question, 0.0..height - self.below_buttons(), window)
    }

    /// The space below the buttons of a question. It doesn't matter whether that's visible.
    pub fn below_buttons(&self) -> f32 {
        self.palette.space(0.6).into()
    }
}

/// The space between a sign and its text.
const REMARK: f32 = 0.5;

/// How much is left to see of a change that somebody has taken back.
const UNDONE: f32 = 0.45;

/// What the button does that allows everything.
const ABOUT_ALL: &str = "Allows this, and nothing in this session asks any more. You can switch that \
                         off below the prompt.  Alt+A";
/// The same in a session that an automation has started.
const ABOUT_RUN: &str = "Allows this, and nothing asks any more, but only in this run. You can switch \
                         that off below the prompt.  Alt+A";
const ABOUT_ALL_RUNS: &str = "Allows this, and nothing asks any more in this and all later runs of the \
                              automation. You can switch that off below the prompt, or on the page \
                              “Automations”.  Alt+A";

/// The text of a prompt has at least this much room next to its author.
const LEAST_TEXT: f32 = 10.0;

/// How far a row is to the right of what it belongs to.
const INDENT: f32 = 1.5;
/// The same for what's in a list.
const LIST: f32 = 1.7;

/// The space between a frame and what's in it.
const INSIDE: f32 = 0.8;

/// So much of the title of a line is enough to tell it from others.
const ENOUGH_OF_A_TITLE: f32 = 20.0;
/// What else is in such a line: the icons, and the space between everything.
const AROUND_A_TITLE: f32 = 5.5;

/// The space beside what the user has written, in the box around that.
pub const BUBBLE: f32 = 0.9;

/// Nothing that covers something else is narrower than this.
const NARROW: f32 = 24.0;

/// What a row looks like besides its content.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    /// The part of its text that's selected.
    pub selected: Option<Range<usize>>,
    /// Those that the user is looking for, and the one where they are.
    pub found: Ranges,
    pub found_now: Option<Range<usize>>,
    /// What the keyboard has reached.
    pub current: Option<Spot>,
    /// Whether the buttons of a question count.
    pub ready: Ready,
    /// Only for boards: whether keys come here.
    pub has_keys: bool,
    /// The number of a board, and its cell below the mouse.
    pub pointed: Option<(usize, Cell)>,
    /// What the user hears, if that's in this row.
    pub heard: Option<Heard>,
}

pub struct RowView {
    row: Row,
    state: State,
    width: Pixels,
    shared: Rc<Shared>,
}

impl RowView {
    pub fn new(row: Row, state: State, width: Pixels, shared: &Rc<Shared>) -> Self {
        Self {
            row,
            state,
            width,
            shared: shared.clone(),
        }
    }

    /// Takes over what the row is now. It has to be measured after that.
    pub fn update(&mut self, row: &Row, state: State, width: Pixels) {
        (self.row, self.state, self.width) = (row.clone(), state, width);
    }

    /// Returns whether it looks the same as before.
    pub fn show(&mut self, state: State) -> bool {
        let is_same = self.state == state;
        self.state = state;
        is_same
    }

    /// Whether it shows a time that goes on.
    pub fn has_clock(&self) -> bool {
        match &*self.row.content {
            Content::Line(line) => matches!(line.time, Some(Time::Since(_))),
            Content::Working(working) => working.since.is_some() && !working.asks,
            _ => false,
        }
    }

    pub(super) fn palette(&self) -> &Palette {
        &self.shared.palette
    }

    pub(super) fn shared(&self) -> &Rc<Shared> {
        &self.shared
    }

    pub(super) fn key(&self) -> Key {
        self.row.key
    }

    pub(super) fn row(&self) -> &Row {
        &self.row
    }

    pub(super) fn width(&self) -> Pixels {
        self.width
    }

    /// Does what a spot is for.
    pub(super) fn act(&self, spot: Spot) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (transcript, key) = (self.shared.transcript.clone(), self.row.key);
        move |click, window, cx| {
            // The host may have been faster than the second click of two. By then, the button says something else.
            if matches!(spot, Spot::Undo | Spot::UndoAnyway) && click.click_count() > 1 {
                return;
            }
            // It's gone if the window is closing.
            let _ = transcript.update(cx, |transcript, cx| {
                transcript.click(key, spot, window, cx);
            });
        }
    }

    fn look(&self, class: Class) -> Look {
        self.palette().look(class)
    }

    fn plain_passage(&self, text: &Rich, start: usize, look: &Look) -> Passage {
        let runs = self.palette().runs(text, 0..text.text().len(), look);
        let shown = SharedString::from(text.text().to_owned());
        let codes = text.styles().iter().filter(|(_, style)| style.code);
        let mut chips: Vec<Range<usize>> = Vec::new();
        for (range, _) in codes {
            match chips.last_mut().filter(|last| last.end == range.start) {
                Some(last) => last.end = range.end,
                None => chips.push(range.clone()),
            }
        }
        let is_other_font = runs.iter().all(|run| run.font.family != look.font.family);
        let place = Place::new(&self.row, start);
        let passage = Passage::new(shown, runs, place, &self.shared.texts)
            .with_chips(chips, self.palette().chip);
        match is_other_font {
            true => passage.level_with(look.clone()),
            false => passage,
        }
    }

    /// Marks what the user has found in the text of this row, and what they've selected.
    fn marked(&self, passage: Passage) -> Passage {
        let palette = self.palette();
        let found = self.state.found.iter().cloned();
        found
            .fold(passage, |passage, it| passage.mark(Some(it), palette.found))
            .mark(self.state.found_now.clone(), palette.found_now)
            .mark(self.state.selected.clone(), palette.selection)
    }

    /// A text of this row that shows what's selected in it. It starts at this place in the text of
    /// the row.
    pub(super) fn passage(&self, text: &Rich, start: usize, look: &Look) -> Passage {
        let palette = self.palette();
        let current = match self.state.current {
            Some(Spot::Link(at)) => {
                let link = at.checked_sub(start).and_then(|at| text.link_at(at));
                link.map(|link| start + link.shown.start..start + link.shown.end)
            }
            _ => None,
        };
        let passage = self.plain_passage(text, start, look);
        self.marked(passage.mark(current, palette.ring.opacity(0.35)))
    }

    fn text(&self, text: &Rich, class: Class) -> Div {
        self.text_with(text, 0, self.look(class))
    }

    fn text_with(&self, text: &Rich, start: usize, look: Look) -> Div {
        let passage = self.passage(text, start, &look);
        sized(&look).w_full().cursor_text().child(passage)
    }

    /// `continues` says that its first line has started in the row before.
    pub(super) fn code(&self, text: &Rich, start: usize, continues: bool) -> Div {
        let look = self.look(Class::Code);
        let wraps = self.wraps(self.palette().space(0.5), continues);
        let passage = self.passage(text, start, &look).with_wraps(wraps);
        sized(&look).w_full().cursor_text().child(passage)
    }

    fn wraps(&self, distance: Pixels, continues: bool) -> Wraps {
        Wraps {
            color: self.palette().muted.opacity(0.7),
            distance,
            continues,
        }
    }

    fn label(&self, text: impl Into<SharedString>, class: Class) -> Div {
        sized(&self.look(class)).child(text.into())
    }

    fn icon(&self, icon: Icon, color: Hsla) -> Svg {
        icon.show(self.palette().space(1.0), color)
    }

    pub(super) fn has_keys(&self) -> bool {
        self.state.has_keys
    }

    /// The cell of this board that's below the mouse.
    pub(super) fn pointed(&self, board: usize) -> Option<Cell> {
        let (it, cell) = self.state.pointed?;
        (it == board).then_some(cell)
    }

    pub(super) fn heard(&self) -> Option<&Heard> {
        self.state.heard.as_ref()
    }

    /// Whether the keyboard is at this spot.
    pub(super) fn is_at(&self, spot: Spot) -> bool {
        self.state.current == Some(spot)
    }

    pub(super) fn ring(&self, spot: Spot) -> Hsla {
        match self.is_at(spot) {
            true => self.palette().ring,
            false => transparent_black(),
        }
    }

    fn space(&self) -> Pixels {
        self.palette().gap(self.row.gap)
    }

    fn inside(&self) -> Pixels {
        inside(&self.row, self.width, self.palette())
    }

    fn content(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        match &*self.row.content {
            Content::View(view) => grown(self.view(view, self.inside(), window, cx)),
            Content::Drawn(drawn) => grown(self.drawn(drawn)),
            Content::Older(older) => grown(self.older(older)),
            Content::Prompt(prompt) => grown(self.prompt(prompt, self.shown(window, cx))),
            Content::Block {
                block, is_thought, ..
            } => {
                let (space, width) = (self.space(), self.inside());
                let shown = self.shown(window, cx);
                grown(self.block(block, 0, *is_thought, space, width, shown))
            }
            Content::Line(line) => grown(self.line(line, window).test_support()),
            Content::Detail(detail) => grown(self.detail(detail)),
            Content::Images(_) | Content::Recordings { .. } => {
                grown(self.shown(window, cx).unwrap_or_else(div))
            }
            Content::Question(question) => grown(self.question(question)),
            Content::Choice(choice) => grown(self.choice(choice)),
            Content::Note(note) => grown(self.note(note)),
            Content::Failure(failure) => grown(self.failure(failure)),
            Content::Footer(footer) => grown(self.footer(footer)),
            Content::Working(working) => grown(self.working(working)),
        }
    }

    /// Everything in there that can be seen or heard.
    fn shown(&self, window: &Window, cx: &App) -> Option<Div> {
        match (self.images(window, cx), self.recordings(window, cx)) {
            (Some(images), Some(recordings)) => {
                let column = div().w_full().flex().flex_col();
                let column = column.gap(self.palette().space(0.4));
                Some(column.child(images).child(recordings))
            }
            (images, recordings) => images.or(recordings),
        }
    }

    fn older(&self, older: &Older) -> Div {
        let row = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(self.palette().space(0.4))
            .py(self.palette().space(0.8));
        match older {
            Older::Waiting | Older::Loading => {
                row.child(self.label("Loading older turns…", Class::Small))
            }
            Older::Failed(problem) => {
                let text = format!("The older turns couldn't be loaded: {problem}");
                let button = Button::new("older").label("Try again").small();
                row.child(self.label(text, Class::Small)).child(self.button(
                    button,
                    Spot::LoadOlder,
                    true,
                ))
            }
        }
    }

    /// A button that only does something if it's enabled. The keyboard reaches it in another way.
    pub(super) fn button(&self, button: Button, spot: Spot, is_enabled: bool) -> Div {
        let button = button.tab_stop(false).disabled(!is_enabled);
        let button = match is_enabled {
            true => button.on_click(self.act(spot)),
            false => button,
        };
        div()
            .debug_selector(|| format!("{spot:?}"))
            .relative()
            .rounded(self.palette().radius)
            .border_2()
            .border_color(self.ring(spot))
            // Otherwise, a selection would start here.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(button)
    }

    /// Remembers where the row is. It has to be above everything else in there.
    fn place(&self) -> impl IntoElement {
        let (shared, key) = (self.shared.clone(), self.row.key);
        let insert = |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        };
        let remember = move |_: Bounds<Pixels>, hitbox: Hitbox, _: &mut Window, _: &mut App| {
            shared.places.borrow_mut().insert(key, hitbox);
        };
        canvas(insert, remember).absolute().inset_0()
    }

    fn prompt(&self, prompt: &Prompt, shown: Option<Div>) -> Div {
        let palette = self.palette();
        let (small, radius) = (palette.space(0.6), palette.radius * 1.5);
        let now = Timestamp::now();
        let time = prompt.at.map(|at| words::time(at, now, &self.shared.zone));
        let head = [prompt.author.clone(), time];
        let head: Vec<String> = head.into_iter().flatten().collect();
        let has_head = prompt.is_first && !head.is_empty();
        let text = match prompt.code {
            None => self.text(&prompt.text, Class::Body),
            Some((is_first, is_last)) => {
                let code = self.code(&prompt.text, 0, prompt.continues);
                let inside = palette.space(0.45);
                let around = |row: Div, space: Pixels| {
                    row.when(is_first, |row| row.pt(space))
                        .when(is_last, |row| row.pb(space))
                };
                let code = around(div().w_full(), inside)
                    .px(palette.space(0.8))
                    .bg(palette.background.opacity(0.7))
                    .when(is_first, |row| row.rounded_t(palette.radius))
                    .when(is_last, |row| row.rounded_b(palette.radius))
                    .child(code);
                filled(around(div().w_full(), palette.space(0.3)), code)
            }
        };
        let text = filled(div().flex_1().min_w_0(), text);
        let line = div().w_full().flex().gap_x(palette.space(1.0));
        let line = match has_head {
            // In a narrow view, its author would leave no room for the text, so that goes below them.
            true => {
                let head = self.label(head.join(" · "), Class::Small);
                let head = head.line_height(self.look(Class::Body).line);
                line.flex_wrap_reverse()
                    .child(text.min_w(palette.space(LEAST_TEXT)))
                    .child(head.max_w_full().flex_none().self_start())
            }
            false => line.child(text),
        };
        let row = div()
            .w_full()
            .relative()
            .bg(palette.prompt)
            .px(palette.space(BUBBLE))
            .when(prompt.is_first, |row| row.pt(small).rounded_t(radius))
            .when(prompt.is_last, |row| row.pb(small).rounded_b(radius));
        // Without a text, there's no line for that either.
        let has_line = has_head || shown.is_none() || !prompt.text.is_empty();
        let row = match has_line {
            true => filled(row, line),
            false => row.flex().flex_col(),
        };
        row.children(shown.map(|shown| {
            let shown = div().w_full().pt(palette.space(0.4)).child(shown);
            shown.when(!prompt.is_last, |shown| shown.pb(palette.space(0.4)))
        }))
        .when(!prompt.attachments.is_empty(), |row| {
            let names = format!("Attached: {}", prompt.attachments.join(", "));
            row.child(self.label(names, Class::Small).pt(palette.space(0.3)))
        })
        .children(prompt.fold.as_ref().map(|fold| {
            let button = Button::new("fold").label(fold.clone()).small().ghost();
            div()
                .flex()
                .pt(palette.space(0.3))
                .child(self.button(button, Spot::Toggle, true))
        }))
    }

    /// `space` is the one above it. What's `shown` comes below its text, or takes its place.
    pub(super) fn block(
        &self,
        block: &Block,
        start: usize,
        is_thought: bool,
        space: Pixels,
        width: Pixels,
        shown: Option<Div>,
    ) -> Div {
        let mut look = self.look(match &block.kind {
            Kind::Heading(level, _) => Class::Heading(*level),
            _ => Class::Body,
        });
        if is_thought {
            look.color = self.palette().muted;
            look.size *= 0.93;
        }
        let line = look.line;
        let content = match &block.kind {
            Kind::Text(text) | Kind::Heading(_, text) => self.text_with(text, start, look),
            Kind::Code(code) => {
                let info = code.is_first.then_some(&*code.fence.info);
                let text = self.code(&code.text, start, code.continues);
                self.code_box(text, info, code.is_first, code.is_last)
            }
            Kind::Table(table) => self.table(table, block, start, width),
            Kind::Rule => {
                let line = div().w_full().h(px(1.0)).bg(self.palette().border);
                div().w_full().py(self.palette().space(0.4)).child(line)
            }
        };
        let content = match shown {
            None => content,
            Some(shown) if self.row.content.is_only_images() => shown,
            Some(shown) => {
                let shown = div().w_full().pt(self.palette().space(0.6)).child(shown);
                div().w_full().flex().flex_col().child(content).child(shown)
            }
        };
        self.nested(block, content, line, space)
    }

    /// Puts a block into its lists and quotes.
    fn nested(&self, block: &Block, content: Div, line: Pixels, space: Pixels) -> Div {
        let palette = self.palette();
        let mut row = content;
        let mut markers = Some(&block.markers).filter(|markers| !markers.is_empty());
        // The space above it is inside of what also contains the row above.
        let spaced = |row: Div| filled(div().w_full().pt(space), row);
        for (depth, nest) in block.nest.iter().enumerate().rev() {
            if depth + 1 == block.shared {
                row = spaced(row);
            }
            row = match nest {
                Nest::Quote => {
                    let quote = div().w_full().pl(palette.space(0.8));
                    filled(quote.border_l_2().border_color(palette.border), row)
                }
                Nest::List => {
                    let marker = markers.take().map(|markers| {
                        let markers = markers.iter().map(|marker| self.marker(*marker, line));
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .w(self.indent() - palette.space(0.4))
                            .flex()
                            .justify_end()
                            .gap(palette.space(0.2))
                            .children(markers)
                    });
                    let item = div().w_full().relative().pl(self.indent());
                    filled(item.children(marker), row)
                }
            };
        }
        match block.shared {
            0 => spaced(row),
            _ => row,
        }
    }

    /// How far each list is indented.
    fn indent(&self) -> Pixels {
        self.palette().space(LIST)
    }

    fn marker(&self, marker: Marker, line: Pixels) -> Div {
        let palette = self.palette();
        let place = div()
            .h(line)
            .flex()
            .items_center()
            .text_color(palette.muted);
        match marker {
            Marker::Bullet => place.child("•"),
            Marker::Number(number, end) => place.child(format!("{number}{end}")),
            Marker::Task { is_done } => {
                let (icon, color) = match is_done {
                    true => (Icon::Done, palette.active),
                    false => (Icon::Task, palette.muted),
                };
                place.child(self.icon(icon, color))
            }
        }
    }

    /// The box around code. Long code is in several rows, each with a part of the box.
    pub(super) fn code_box(
        &self,
        code: Div,
        info: Option<&str>,
        is_first: bool,
        is_last: bool,
    ) -> Div {
        let palette = self.palette();
        let info = info.filter(|info| !info.is_empty());
        let row = self.boxed(is_first, is_last).group("code");
        row.when_some(info, |row, info| {
            let info = SharedString::from(info.to_owned());
            row.child(self.label(info, Class::Small).pb(palette.space(0.2)))
        })
        .child(code)
        .children(self.copy_button().filter(|_| is_first))
    }

    pub(super) fn boxed(&self, is_first: bool, is_last: bool) -> Div {
        let palette = self.palette();
        div()
            .w_full()
            .relative()
            .overflow_hidden()
            .bg(palette.surface)
            .border_color(palette.border)
            .border_x_1()
            .px(palette.space(0.8))
            .when(is_first, |row| {
                row.border_t_1()
                    .rounded_t(palette.radius)
                    .pt(palette.space(0.5))
            })
            .when(is_last, |row| {
                row.border_b_1()
                    .rounded_b(palette.radius)
                    .pb(palette.space(0.5))
            })
    }

    /// Copies everything in the box. It's only there while the mouse is.
    fn copy_button(&self) -> Option<Div> {
        // The box isn't all of the row, so nobody could say what belongs to it.
        if let Content::View(_) = &*self.row.content {
            return None;
        }
        let space = self.palette().space(0.3);
        Some(self.copy_icon().absolute().top(space).right(space))
    }

    fn copy_icon(&self) -> Div {
        let palette = self.palette();
        let (transcript, key) = (self.shared.transcript.clone(), self.row.key);
        let button = div()
            .id("copy")
            .p(palette.space(0.25))
            .rounded(palette.radius)
            .bg(palette.background)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .child(self.icon(Icon::Copy, palette.muted))
            .on_click(move |_, _, cx| {
                let _ = transcript.update(cx, |transcript, cx| transcript.copy_box(key, cx));
            });
        div()
            .debug_selector(|| "copy".into())
            .flex_none()
            .invisible()
            .group_hover("code", |style| style.visible())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(button)
    }

    fn table(&self, table: &Table, block: &Block, start: usize, width: Pixels) -> Div {
        let palette = self.palette();
        let padding = palette.space(0.6);
        let size = palette.size * self.shared.breadth;
        let inside = width - nested(block, palette);
        let widths = widths(&table.columns, inside, size, padding * 2.0);
        let look = self.look(Class::Body);
        let mut head = look.clone();
        head.font.weight = FontWeight::SEMIBOLD;
        let mut cells = table.cells();
        let rows = table.rows.iter().enumerate().map(|(index, row)| {
            let is_head = table.is_first && index == 0;
            let look = if is_head { &head } else { &look };
            let cells = cells.by_ref().take(row.len()).map(|cell| {
                let column = table.columns.get(cell.column);
                let alignment = column.map_or(Alignment::Left, |column| column.alignment);
                let place = div()
                    .w(*widths.get(cell.column).unwrap_or(&Pixels::ZERO))
                    .flex_none()
                    .px(padding)
                    .py(palette.space(0.3))
                    .flex();
                let place = match alignment {
                    Alignment::Left => place,
                    Alignment::Center => place.justify_center(),
                    Alignment::Right => place.justify_end(),
                };
                let passage = self.passage(cell.text, start + cell.start, look);
                place.child(sized(look).min_w_0().cursor_text().child(passage))
            });
            let border = if is_head { 1.0 } else { 0.6 };
            div()
                .flex()
                .border_b_1()
                .border_color(palette.border.opacity(border))
                .children(cells.collect::<Vec<_>>())
        });
        div()
            .w_full()
            .flex()
            .child(div().flex().flex_col().children(rows.collect::<Vec<_>>()))
    }

    fn line(&self, line: &Line, window: &Window) -> Stateful<Div> {
        let palette = self.palette();
        let small = self.look(Class::Small);
        let (icon, color) = match line.what {
            What::Thought { is_over } => {
                let color = if is_over {
                    palette.muted
                } else {
                    palette.active
                };
                (Icon::Thought, color)
            }
            What::Group { is_live, .. } => {
                let color = if is_live {
                    palette.active
                } else {
                    palette.muted
                };
                (Icon::Group, color)
            }
            What::Call(status) => (tool_icon(line.tool), self.status_color(status)),
            What::Outcome { tone, is_known } => {
                let color = if is_known {
                    self.tone_color(tone)
                } else {
                    palette.active
                };
                (tool_icon(line.tool), color)
            }
        };
        let note_color = match line.what {
            What::Call(Status::Failed)
            | What::Group {
                has_problem: true, ..
            } => palette.danger,
            What::Call(Status::Lost | Status::NeedsSignIn | Status::NotRun) => palette.warning,
            What::Outcome { tone, .. } => self.tone_color(tone),
            _ => palette.muted,
        };
        let time = line.time.and_then(|time| match time {
            // That's as good as no time at all.
            Time::Took(took) if took < 100 => None,
            Time::Took(took) => Some(words::duration(took)),
            Time::Since(since) => Some(words::elapsed(since, Timestamp::now())),
        });
        let time = time.map(SharedString::from);
        let mut title = self.look(Class::Line);
        if let What::Thought { .. } = line.what {
            title.color = palette.muted;
        }
        let end = line.title.text().len();
        let code = line.code.unwrap_or(end);
        let mut runs = palette.runs(&line.title, 0..code, &title);
        runs.extend(palette.runs(&line.title, code..end, &self.look(Class::Code)));
        let text = SharedString::from(line.title.text().to_owned());
        let note = SharedString::from(line.note.clone());
        let width = |text: &SharedString, look: &Look, runs: &[TextRun]| {
            let system = window.text_system();
            system.shape_line(text.clone(), look.size, runs, None).width
        };
        let beside = |text: &SharedString| width(text, &small, &[small.run(text.len())]);
        let has_room = || {
            // Of a path, the name of the file is enough. What stands for the rest is as wide as the slash.
            let name = text.rfind(['/', '\\']).filter(|_| line.keeps_end);
            let enough = match name.map(|start| SharedString::from(text[start..].to_owned())) {
                Some(name) => {
                    let code = self.look(Class::Code);
                    width(&name, &code, &[code.run(name.len())])
                }
                None => width(&text, &title, &runs),
            };
            let enough = match line.keeps_words && !line.keeps_end {
                // There's another place for the note.
                true => enough,
                false => enough.min(palette.space(ENOUGH_OF_A_TITLE)),
            };
            let others = beside(&note) + time.as_ref().map_or(Pixels::ZERO, beside);
            enough + others + palette.space(AROUND_A_TITLE) <= self.inside()
        };
        // It says nothing bad then. So it goes first, because the title says what this is about.
        let can_go = line.keeps_words || line.what == What::Call(Status::Done);
        let is_beside = !note.is_empty() && (!can_go || has_room());
        let is_below = !note.is_empty() && !is_beside && line.keeps_words;
        let about = || {
            sized(&small)
                .debug_selector(|| "note".into())
                .text_color(note_color)
                .child(note.clone())
        };
        let passage = Passage::new(text, runs, Place::new(&self.row, 0), &self.shared.texts);
        let wraps = line.keeps_words && line.code.is_none();
        let passage = match line.keeps_end {
            _ if wraps => passage,
            true => passage.in_one_line_to_its_end(title.clone()),
            false => passage.in_one_line(title.clone()),
        };
        let passage = self.marked(passage);
        let chevron = line.is_open.map(|is_open| {
            let icon = if is_open { Icon::Open } else { Icon::Closed };
            self.icon(icon, palette.muted.opacity(0.7))
        });
        let can_open = line.is_open.is_some();
        let (size, space) = (palette.space(1.0), palette.space(0.5));
        let first = div()
            .w_full()
            .flex()
            .items_center()
            .gap(space)
            .child(self.icon(icon, color))
            .child(
                sized(&title)
                    .min_w_0()
                    .flex_shrink_1()
                    .when(!wraps, |title| title.overflow_hidden().whitespace_nowrap())
                    .child(passage),
            )
            .when(is_beside, |row| {
                let most = if line.keeps_words { 1.0 } else { 0.5 };
                row.child(about().flex_none().max_w(relative(most)).truncate())
            })
            .child(div().flex_1())
            .children(time.map(|time| sized(&small).flex_none().child(time)))
            .children(chevron);
        div()
            .id("line")
            .role(accesskit::Role::Button)
            .aria_label(format!("{} {}", line.title.text(), line.note))
            .when_some(line.is_open, |row, is_open| row.aria_expanded(is_open))
            .w_full()
            .px(palette.space(0.35))
            .py(palette.space(0.12))
            .rounded(palette.radius)
            .border_1()
            .border_color(self.ring(Spot::Toggle))
            .when(can_open, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(palette.hover))
                    .on_click(self.act(Spot::Toggle))
            })
            .child(first)
            .when(is_below, |row| row.child(about().pl(size + space)))
    }

    fn tone_color(&self, tone: changes::Tone) -> Hsla {
        let palette = self.palette();
        match tone {
            changes::Tone::Failed => palette.danger,
            changes::Tone::Warning => palette.warning,
            changes::Tone::Quiet => palette.muted,
        }
    }

    fn status_color(&self, status: Status) -> Hsla {
        let palette = self.palette();
        match status {
            Status::Writing | Status::Running(_) => palette.active,
            Status::Failed => palette.danger,
            Status::Lost | Status::NeedsSignIn | Status::NotRun | Status::Asks => palette.warning,
            Status::Done
            | Status::Cancelled
            | Status::Denied
            | Status::Skipped
            | Status::Unfinished
            | Status::Unknown => palette.muted,
        }
    }

    fn detail(&self, detail: &Detail) -> Div {
        let palette = self.palette();
        match detail {
            Detail::Caption(text) => self.text(text, Class::Small),
            Detail::Note(text) => self.text(text, Class::Small),
            Detail::Problem(text) => {
                self.remark(Icon::Warning, palette.warning, text, Class::Small)
            }
            Detail::Want(privilege, text) => {
                let icon = match privilege {
                    PrivilegeKind::Network => Icon::Network,
                    PrivilegeKind::Secret => Icon::Secret,
                    PrivilegeKind::Program => Icon::Command,
                    PrivilegeKind::Folder => Icon::Folder,
                    PrivilegeKind::Conversation => Icon::Conversation,
                    PrivilegeKind::Costs => Icon::Costs,
                    PrivilegeKind::Other => Icon::Other,
                };
                self.remark(icon, palette.text, text, Class::Body)
            }
            Detail::Change(text) => self.remark(Icon::Edit, palette.text, text, Class::Body),
            Detail::Toggle { text, is_open } => {
                let icon = if *is_open { Icon::Open } else { Icon::Closed };
                let button = Button::new("toggle").label(text.clone()).small().outline();
                let button = button.icon(icon.in_button());
                let button = self.button(button, Spot::Toggle, true);
                // It belongs to the text above it, which has an icon before it.
                div()
                    .w_full()
                    .flex()
                    .pl(palette.space(1.0 + REMARK) - px(2.0))
                    .child(button)
            }
            Detail::Quote(text) => {
                let quote = div()
                    .w_full()
                    .pl(palette.space(0.6))
                    .border_l_2()
                    .border_color(palette.muted.opacity(0.4))
                    .child(self.text(text, Class::Small));
                // It belongs to the text above it, which has an icon before it.
                filled(div().w_full().pl(palette.space(1.0 + REMARK)), quote)
            }
            Detail::Means(text) => self.remark(Icon::Info, palette.warning, text, Class::Body),
            Detail::Code {
                text,
                role,
                continues,
                is_first,
                is_last,
            } => {
                let code = self.code(text, 0, *continues);
                let row = self.code_box(code, None, *is_first, *is_last);
                match role {
                    Role::Command => row.bg(palette.background),
                    Role::Values | Role::Output | Role::File => row,
                }
            }
            Detail::Diff {
                piece,
                is_first,
                is_last,
                is_undone,
                has_copy,
            } => {
                let opacity = if *is_undone { UNDONE } else { 1.0 };
                self.boxed(*is_first, *is_last)
                    .group("code")
                    .child(self.diff(piece, 0, *is_last).opacity(opacity))
                    .children(self.copy_button().filter(|_| *has_copy))
            }
            Detail::Undo(offer) => match offer.edge {
                Some(edge) => self
                    .boxed(edge.is_first, false)
                    .child(self.offer(offer, Some(edge))),
                None => self.offer(offer, None),
            },
            Detail::Fold(text) => {
                let label = SharedString::from(text.text().to_owned());
                let button = Button::new("fold").label(label).small().ghost();
                self.boxed(false, false)
                    .flex()
                    .justify_center()
                    .py(palette.space(0.2))
                    .child(self.button(button, Spot::Toggle, true))
            }
        }
    }

    /// A row where somebody can take something back. The upper edge of a change has the sign for lines that are left
    /// out, and its button is at the end of the line.
    fn offer(&self, offer: &Offer, edge: Option<Edge>) -> Div {
        let palette = self.palette();
        let space = palette.space(0.6);
        let sign = edge.map(|edge| {
            let sign = if edge.has_gap { "⋯" } else { "" };
            let text = format!("{:>digits$} {sign}", "", digits = edge.digits);
            self.label(text, Class::Code).text_color(palette.muted)
        });
        let says = match &offer.state {
            undo::State::Done(text, _) => Some(self.text(text, Class::Small)),
            _ => offer
                .done
                .clone()
                .map(|done| self.label(done, Class::Small)),
        };
        let is_asked = matches!(offer.state, undo::State::Asks(_));
        // Without the button, maybe there's nothing in the first line.
        let has_line = says.is_some() || edge.is_some_and(|edge| edge.has_gap);
        let button = offer.button.clone().filter(|_| !is_asked).map(|label| {
            let button = Button::new("undo").label(label).tooltip(offer.hint);
            let button = button.accessibility_label(offer.name().unwrap_or_default());
            let button = match edge {
                Some(_) => button.xsmall().ghost(),
                None => button.small().outline(),
            };
            self.button(button, Spot::Undo, offer.is_ready())
                .flex_none()
        });
        let line = div()
            .w_full()
            .flex()
            .items_center()
            .gap(space)
            .children(sign)
            .children(match edge {
                Some(_) => Some(div().flex_1().min_w_0().children(says)),
                None => says.map(|says| div().min_w_0().child(says)),
            })
            .children(button);
        let problem = match &offer.state {
            undo::State::Asks(text) | undo::State::Stopped(text) => {
                Some(self.remark(Icon::Warning, palette.warning, text, Class::Small))
            }
            _ => None,
        };
        let buttons = is_asked.then(|| {
            let sure = Button::new("undo-anyway").label("Take it back");
            let leave = Button::new("leave").label("Cancel");
            div()
                .flex()
                .gap(palette.space(0.3))
                .pl(palette.space(1.0 + REMARK) - px(2.0))
                .child(self.button(sure.small().outline(), Spot::UndoAnyway, true))
                .child(self.button(leave.small().ghost(), Spot::Leave, true))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(palette.space(0.3))
            .when(!is_asked || has_line, |row| row.child(line))
            .children(problem)
            .children(buttons)
            .when(is_asked, |row| row.pb(palette.space(0.4)))
    }

    /// What's in a box with changes.
    pub(super) fn diff(&self, piece: &diff::Piece, start: usize, is_last: bool) -> Div {
        let palette = self.palette();
        let look = self.look(Class::Code);
        let digits = piece.digits();
        let lines = piece.lines.iter().enumerate().map(|(index, line)| {
            let is_start = index > 0 || !piece.continues;
            let number = line.new.or(line.old).filter(|_| is_start);
            let number = number.map_or(String::new(), |number| number.to_string());
            let color = match line.change {
                Change::Added => Some(palette.added),
                Change::Removed => Some(palette.removed),
                Change::Same | Change::Gap => None,
            };
            let sign = match line.change {
                _ if !is_start => " ",
                Change::Gap => "⋯",
                change => change.sign(),
            };
            GutterLine {
                label: format!("{number:>digits$} {sign}").into(),
                color: color.map(|color| color.opacity(0.1)),
            }
        });
        let gutter = Gutter {
            lines: lines.collect(),
            goes_on: !is_last,
            look: Look {
                color: palette.muted,
                ..look.clone()
            },
            padding: palette.space(0.8),
        };
        // A sign, and a space on both sides of it.
        let column = look.size * 0.6;
        let width = column * (digits + 3) as f32;
        let mut passage = self
            .plain_passage(&piece.text, start, &look)
            .with_gutter(gutter, width)
            .with_wraps(self.wraps(column * 2.0, piece.continues));
        for line in &piece.lines {
            let color = match line.change {
                Change::Added => palette.added,
                _ => palette.removed,
            };
            let Range { start: from, end } = line.changed;
            let changed = (from < end).then_some(start + from..start + end);
            passage = passage.mark(changed, color.opacity(0.22));
        }
        let passage = self.marked(passage);
        sized(&look).w_full().pl(width).cursor_text().child(passage)
    }

    /// Whatever comes below this can look like anything, so it says who has drawn that.
    fn drawn(&self, drawn: &Drawn) -> Div {
        let palette = self.palette();
        let text = match (&*drawn.extension, drawn.shows_code) {
            // The code is from the model.
            (name, Some(true)) => format!("The extension {name} can draw this"),
            ("", _) => "From an extension".to_owned(),
            (name, _) => format!("From the extension {name}"),
        };
        let row = div()
            .w_full()
            .group("code")
            .relative()
            .flex()
            .items_center()
            .gap(palette.space(REMARK))
            .child(self.icon(Icon::Extension, palette.muted))
            .child(self.label(text, Class::Small).flex_1().min_w_0().truncate());
        let Some(shows_code) = drawn.shows_code else {
            return row;
        };
        let label = match shows_code {
            true => "Show what the extension makes of this",
            false => "Show the code",
        };
        let button = Button::new("drawing")
            .icon(Icon::Code.in_button())
            .tooltip(label)
            .accessibility_label(label)
            .selected(shows_code)
            .xsmall()
            .ghost();
        // The code has a sign of its own for that.
        row.when(!shows_code, |row| row.child(self.copy_icon()))
            .child(self.button(button, Spot::Toggle, true).flex_none())
    }

    fn question(&self, question: &Question) -> Div {
        let palette = self.palette();
        let head = Look {
            font: self.look(Class::Heading(9)).font,
            ..self.look(Class::Body)
        };
        div()
            .w_full()
            .flex()
            .gap(palette.space(0.6))
            .child(
                div()
                    .h(head.line)
                    .flex()
                    .items_center()
                    .child(self.icon(Icon::Warning, palette.warning)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.wish(question, &head))
                    .when(!question.reason.is_empty(), |text| {
                        text.child(self.text(&question.reason, Class::Body))
                    }),
            )
    }

    /// What the agent wants to do, and where if that's another device.
    fn wish(&self, question: &Question, look: &Look) -> Div {
        let Some(device) = &question.device else {
            return sized(look).child(SharedString::from(question.title.clone()));
        };
        let palette = self.palette();
        let title = SharedString::from(format!("{} on", question.title));
        // It looks like code in a sentence, which doesn't touch the next line either.
        let name = div()
            .min_w_0()
            .px(palette.space(0.3))
            .line_height(look.line * 0.8)
            .rounded(px(4.0))
            .bg(palette.chip)
            .child(SharedString::from(device.clone()));
        sized(look)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(palette.space(0.3))
            .child(div().min_w_0().child(title))
            .child(name)
    }

    fn choice(&self, choice: &Choice) -> Div {
        let palette = self.palette();
        let load = choice.can_load().then(|| {
            let button = Button::new("load").label("Load it again");
            let button = match choice.is_view_only {
                true => button.outline(),
                false => button.primary(),
            };
            self.button(button, Spot::Load, true)
        });
        let problem = choice.problem.as_ref().map(|problem| {
            let text = format!("Your answer didn't get through: {problem}");
            self.label(text, Class::Small).text_color(palette.danger)
        });
        let row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(palette.space(0.3));
        if choice.is_view_only {
            let text = "Somebody with full control has to answer this.";
            let text = self.label(text, Class::Small).min_w_0();
            return row.child(text).children(load).children(problem);
        }
        let is_ready = choice.is_open() && self.state.ready == Ready::Now;
        let hint = match (choice.answer, choice.known, self.state.ready) {
            (Some(true), ..) => "Allowing…",
            (Some(false), ..) => "Denying…",
            (None, Known::Coming, _) => "What this is about is still loading.",
            (None, _, Ready::Unseen) => "Scroll through all of it first.",
            (None, Known::Failed | Known::Hidden, _) => {
                "Nobody can say what exactly this would do."
            }
            (None, Known::All, _) => "",
        };
        let allow = Button::new("allow");
        let allow = match &choice.device {
            None => allow.label("Allow"),
            Some(device) => {
                let label = SharedString::from(format!("Allow on {device}"));
                // A long name can need several lines, and nothing of it may be missing.
                allow
                    .accessibility_label(label.clone())
                    .h_auto()
                    .min_h_8()
                    .py_1()
                    .child(
                        div()
                            .debug_selector(|| "name".into())
                            .min_w_0()
                            .whitespace_normal()
                            .child(label),
                    )
            }
        };
        let allow = match choice.known {
            Known::All | Known::Coming => allow.primary(),
            // It shouldn't be the first thing to do.
            Known::Failed | Known::Hidden => allow.outline(),
        };
        let deny = Button::new("deny").label("Deny").outline();
        // It's a bit apart, because it's about more than this question.
        let all = choice.offers_all.then(|| {
            let all = Button::new("allow-all").label("Allow all").outline();
            let all = self.button(all, Spot::ApproveAll, is_ready);
            let widest = palette.space(22.0);
            let transcript = self.shared.transcript.clone();
            let about = move |window: &mut Window, cx: &mut App| {
                let transcript = transcript.upgrade();
                let text = match transcript.map(|it| it.read(cx).scope()).unwrap_or_default() {
                    Scope::Session => ABOUT_ALL,
                    Scope::Run => ABOUT_RUN,
                    Scope::AllRuns => ABOUT_ALL_RUNS,
                };
                let words = move |_: &mut Window, _: &mut App| div().max_w(widest).child(text);
                Tooltip::element(words).build(window, cx)
            };
            let all = all.ml(palette.space(1.0)).id("about-all");
            all.tooltip(about)
        });
        // Beside a long name, there may not be enough space for the longest hint that this question
        // can have. Then hints go below it.
        let longest = palette.space(match choice.known {
            Known::All => 13.0,
            Known::Coming | Known::Failed | Known::Hidden => 18.0,
        });
        row.child(self.button(allow, Spot::Approve, is_ready).min_w_0())
            .child(self.button(deny, Spot::Deny, is_ready))
            .children(all)
            .children(load)
            // It may come and go, but the height has to stay the same.
            .child(
                self.label(hint, Class::Small)
                    .when(!hint.is_empty(), |label| {
                        label.debug_selector(|| "hint".into())
                    })
                    .pl(palette.space(0.4))
                    .flex_1()
                    .when(choice.device.is_some(), |label| label.flex_basis(longest))
                    .min_w_0()
                    .truncate(),
            )
            .children(problem)
    }

    fn note(&self, note: &Note) -> Div {
        let palette = self.palette();
        let (icon, color) = match note.tone {
            Tone::Quiet => (Icon::Info, palette.muted),
            Tone::Warning => (Icon::Warning, palette.warning),
        };
        let text = self.remark(icon, color, &note.text, Class::Small);
        text.px(palette.space(0.35))
    }

    /// A text with a sign that says what it is.
    fn remark(&self, icon: Icon, color: Hsla, text: &Rich, class: Class) -> Div {
        let line = self.look(class).line;
        let place = div().h(line).flex().items_center();
        let text = div().flex_1().min_w_0().child(self.text(text, class));
        div()
            .w_full()
            .flex()
            .gap(self.palette().space(REMARK))
            .child(place.child(self.icon(icon, color)))
            .child(text)
    }

    fn failure(&self, failure: &Failure) -> Div {
        let palette = self.palette();
        let is_over = failure.way == Way::Over;
        let color = if is_over {
            palette.muted
        } else {
            palette.danger
        };
        let look = Look {
            color: if is_over { palette.muted } else { palette.text },
            ..self.look(Class::Body)
        };
        let place = div().h(look.line).flex().items_center();
        let again = Button::new("resume").label(match failure.is_resuming {
            true => "Going on…",
            false => "Try again",
        });
        let again = self.button(again.outline().small(), Spot::Resume, !failure.is_resuming);
        let sign_in = Button::new("sign-in").label("Sign in").primary().small();
        let sign_in = self.button(sign_in, Spot::SignIn, true);
        let buttons = match failure.way {
            Way::Over | Way::Prompt | Way::Elsewhere => Vec::new(),
            Way::Resume => vec![again],
            Way::SignIn => vec![sign_in, again],
        };
        let problem = failure.problem.as_ref().map(|problem| {
            let text = format!("That didn't work: {problem}");
            self.label(text, Class::Small).text_color(palette.danger)
        });
        div()
            .w_full()
            .flex()
            .gap(palette.space(0.6))
            .when(!is_over, |row| {
                row.p(palette.space(0.7))
                    .rounded(palette.radius)
                    .border_1()
                    .border_color(palette.danger.opacity(0.5))
                    .bg(palette.danger.opacity(0.06))
            })
            .when(is_over, |row| row.px(palette.space(0.35)))
            .child(place.child(self.icon(Icon::Cross, color)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.text_with(&failure.text, 0, look))
                    .when(!buttons.is_empty(), |text| {
                        let row = div().flex().gap(palette.space(0.2)).pt(palette.space(0.4));
                        text.child(row.children(buttons))
                    })
                    .children(problem),
            )
    }

    fn footer(&self, footer: &Footer) -> Div {
        let end = match footer.end {
            End::Done | End::Unfinished => None,
            End::Stopped => Some("Stopped"),
            End::Failed => Some("Failed"),
            End::Steered => Some("Goes on with the next message"),
        };
        let parts = end
            .into_iter()
            .map(str::to_owned)
            .chain(footer.parts.iter().cloned());
        let text = parts.collect::<Vec<_>>().join(" · ");
        self.label(text, Class::Small)
            .px(self.palette().space(0.35))
    }

    fn working(&self, working: &Working) -> Div {
        let palette = self.palette();
        let text = match &working.activity {
            _ if working.asks && working.is_view_only => "Waiting for an answer".to_owned(),
            _ if working.asks => "Waiting for your answer".to_owned(),
            _ if working.is_stopping => "Stopping…".to_owned(),
            Some(activity) => activity.clone(),
            None => "Working".to_owned(),
        };
        let color = if working.asks {
            palette.warning
        } else {
            palette.active
        };
        let since = working.since.filter(|_| !working.asks);
        let time = since.map(|since| words::elapsed(since, Timestamp::now()));
        let problem = working.problem.as_ref().map(|problem| {
            let text = format!("It couldn't be stopped: {problem}");
            self.label(text, Class::Small).text_color(palette.danger)
        });
        let stop = Button::new("stop").label("Stop").small().ghost();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(palette.space(0.5))
            .px(palette.space(0.35))
            .child(self.icon(Icon::Dot, color))
            .child(self.label(text, Class::Small))
            .children(time.map(|time| self.label(time, Class::Small)))
            .when(working.has_stop, |row| {
                row.child(self.button(stop, Spot::Stop, !working.is_stopping))
            })
            .children(problem)
    }
}

impl Render for RowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shared.texts.forget(self.row.key);
        self.shared.boards.forget(self.row.key);
        let palette = self.palette();
        let content = self.content(window, cx);
        let space = match &*self.row.content {
            // It has its space already.
            Content::Block { .. } => px(0.0),
            _ => self.space(),
        };
        let row = div()
            .size_full()
            .flex()
            .flex_col()
            .pl(palette.space(INDENT) * f32::from(self.row.level));
        // Rows of a frame are together, so the space between them is in there.
        let (is_first, is_last, color, below) = match self.row.frame {
            Frame::None => return row.pt(space).child(content),
            Frame::Question => (
                matches!(&*self.row.content, Content::Question(_)),
                matches!(&*self.row.content, Content::Choice(_)),
                palette.warning.opacity(0.6),
                px(self.shared.below_buttons()),
            ),
            Frame::Extension { is_last } => (
                matches!(&*self.row.content, Content::Drawn(_)),
                is_last,
                palette.border,
                palette.space(0.7),
            ),
        };
        let above = match self.row.frame {
            Frame::Extension { .. } => palette.space(0.35),
            _ => palette.space(INSIDE),
        };
        let row = row.relative().when(is_first, |row| row.pt(space));
        let frame = div()
            .w_full()
            .flex_grow_1()
            .flex()
            .flex_col()
            .px(palette.space(INSIDE))
            .pt(if is_first { above } else { space })
            .border_color(color)
            .border_x_1()
            .when(is_first, |row| row.border_t_1().rounded_t(palette.radius))
            .when(is_last, |row| {
                row.border_b_1().rounded_b(palette.radius).pb(below)
            });
        match self.row.frame {
            Frame::Question => {
                let frame = frame.bg(palette.warning.opacity(0.07));
                row.child(frame.child(content)).child(self.place())
            }
            _ => row.child(frame.child(content)),
        }
    }
}

/// How much of the width goes to the lists and quotes that a block is in.
pub fn nested(block: &Block, palette: &Palette) -> Pixels {
    let spaces = block.nest.iter().map(|nest| match nest {
        Nest::List => LIST,
        Nest::Quote => 0.95,
    });
    palette.space(spaces.sum())
}

/// How much of a row's width is for its content.
pub fn inside(row: &Row, width: Pixels, palette: &Palette) -> Pixels {
    let indent = palette.space(INDENT) * f32::from(row.level);
    let frame = match row.frame {
        Frame::None => px(0.0),
        Frame::Question | Frame::Extension { .. } => palette.space(INSIDE) * 2.0 + px(2.0),
    };
    width - indent - frame
}

/// Rows have whole pixels of the screen, and what's in them often hasn't. So a row can be a bit
/// higher than what's in it, and that has to grow then. Otherwise, there would be a thin line
/// between the rows of a box or a frame.
fn grown(content: impl Styled + IntoElement) -> AnyElement {
    content.flex_grow_1().into_any_element()
}

/// The same for something inside of something else.
fn filled(outside: Div, inside: Div) -> Div {
    outside.flex().flex_col().child(inside.flex_grow_1())
}

pub fn sized(look: &Look) -> Div {
    div()
        .font(look.font.clone())
        .text_size(look.size)
        .line_height(look.line)
        .text_color(look.color)
}

fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Command => Icon::Command,
        Tool::Edit => Icon::Edit,
        Tool::Read => Icon::Read,
        Tool::Other => Icon::Other,
    }
}

/// How wide the columns of a table are. If there isn't enough space, those with much text get
/// more of it, but each has at least enough for its longest word, if that's possible. `size` is
/// the one of the font, or more if that's a wide one.
pub fn widths(columns: &[Column], space: Pixels, size: Pixels, padding: Pixels) -> Vec<Pixels> {
    let sizes = columns.iter().map(|column| {
        // The widths are only estimates.
        let least = size * column.least * 1.08 + padding + px(2.0);
        let most = size * column.most * 1.08 + padding + px(2.0);
        (f32::from(least), f32::from(most))
    });
    let sizes: Vec<(f32, f32)> = sizes.collect();
    let space = f32::from(space).max(1.0);
    let least: f32 = sizes.iter().map(|size| size.0).sum();
    let most: f32 = sizes.iter().map(|size| size.1).sum();
    let widths = sizes.iter().map(|size| {
        px(if most <= space {
            size.1
        } else if least <= space {
            size.0 + (size.1 - size.0) * (space - least) / (most - least)
        } else {
            size.0 * space / least
        })
    });
    widths.collect()
}
