//! Where everything is: which rows are visible, what covers them, and what the user has seen of a
//! question.

use std::{collections::HashMap, ops::Range, time::Duration};

use gpui_kit::{
    component::{
        Sizable,
        button::{Button, ButtonVariants},
    },
    prelude::*,
    *,
};

use super::{
    Scrolled, Transcript,
    board::Pointed,
    find::{Finding, Ranges},
    icon::Icon,
    images,
    mention::Mentioned,
    mouse::link_at,
    palette::{Class, Palette},
    recordings,
    row::{RowView, State},
};
use crate::{
    document::{Content, Key, Row},
    guard::{Ready, Visible},
    link::Link,
    markdown::Kind,
    recording::Heard,
    scroll::Placed,
    select::Selected,
    spot::Spot,
    want::Want,
};

/// Older turns are loaded when this many rows are left above the view.
const ROWS_LEFT: usize = 12;

/// The space beside the rows of a panel, as a multiple of the font's size.
const PANEL_MARGIN: f32 = 0.9;

/// Lines of text get hard to read if they're longer than this, as a multiple of the font's size.
const WIDEST: f32 = 54.0;

/// What the list draws, and where.
pub struct Layout {
    pub rows: Vec<(AnyElement, Point<Pixels>)>,
    /// What covers them.
    pub above: Vec<(AnyElement, Point<Pixels>)>,
}

impl Transcript {
    pub(super) fn lay_out(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Layout {
        let palette = &self.shared.palette;
        let (left, width) = match self.is_panel() {
            true => {
                let margin = palette.space(PANEL_MARGIN);
                let width = (bounds.size.width - margin * 2.0).max(px(80.0));
                (bounds.left() + margin, width)
            }
            false => column(bounds, palette),
        };
        (self.bounds, self.width) = (bounds, width);
        self.scroll.resize(width.into(), bounds.size.height.into());
        if self.scale != window.scale_factor() {
            // On another screen, other heights have whole pixels.
            self.scale = window.scale_factor();
            self.scroll.forget_heights();
        }
        if let Some(share) = self.bar.take_wanted() {
            let range = self.scroll.total() - f64::from(self.scroll.height());
            // What's at the end may be higher than anybody knows, and the bar can't go further.
            match share < 0.999 {
                true => self.scroll.set_position(share * range.max(0.0)),
                false => self.scroll.go_to_end(),
            }
        }
        self.look_back(window);
        let mut measured = self.measure(window, cx);
        let (above, free) = self.cover(window, cx);
        let ready = self.guard(point(left, bounds.top()), &free, window, cx);

        let marks = self.marks(window);
        let document_rows = self.document.rows();
        let mut rows = Vec::with_capacity(self.scroll.placed().len());
        // Heights have whole pixels of the screen. So if the first row starts with one, all do.
        let first = self.scroll.placed().first().map_or(0.0, |row| row.top);
        let shift = window.pixel_snap(bounds.top() + px(first)) - px(first);
        for placed in self.scroll.placed() {
            let row = &document_rows[placed.index];
            let origin = point(left, window.pixel_snap(shift + px(placed.top)));
            let measured = measured.remove(&placed.index);
            // Whether its buttons count wasn't known then.
            let is_choice = matches!(&*row.content, Content::Choice(_));
            if let Some(element) = measured.filter(|_| !is_choice) {
                rows.push((element, origin));
                continue;
            }
            let ready = ready.get(&row.key).copied();
            let marks = Marks { ready, ..marks };
            let searches = Searches::new(&self.finding, &self.mentioned);
            let state = state(placed.index, row, marks, searches, self.heard.as_ref());
            let is_same = match self.views.get(&row.key) {
                Some(view) => view.update(cx, |view, _| view.show(state)) && !is_choice,
                None => {
                    let view = RowView::new(row.clone(), state, width, &self.shared);
                    self.views.insert(row.key, cx.new(|_| view));
                    true
                }
            };
            let view = self.views[&row.key].clone();
            let space = size(width, px(placed.height));
            let mut element = match is_same {
                true => {
                    let style = StyleRefinement::default().w(space.width).h(space.height);
                    view.cached(style).into_any_element()
                }
                false => view.into_any_element(),
            };
            element.layout_as_root(space.map(AvailableSpace::Definite), window, cx);
            rows.push((element, origin));
        }

        let placed = self.scroll.placed().iter();
        let is_there: Vec<Key> = placed.map(|row| document_rows[row.index].key).collect();
        self.views.retain(|key, _| is_there.contains(key));
        self.shared.keep(|key| is_there.contains(&key));
        Searches::new(&self.finding, &self.mentioned).keep(|key| is_there.contains(&key));
        self.bar
            .update(bounds, self.scroll.position(), self.scroll.total());
        Layout { rows, above }
    }

    /// Finds out which rows are visible. Some of them have to be laid out for that, and these are
    /// their elements.
    fn measure(&mut self, window: &mut Window, cx: &mut App) -> HashMap<usize, AnyElement> {
        let marks = self.marks(window);
        let rows = self.document.rows();
        let searches = Searches::new(&self.finding, &self.mentioned);
        let (views, shared, width) = (&mut self.views, &self.shared, self.width);
        let (scale, heard) = (self.scale, self.heard.as_ref());
        let mut measured = HashMap::new();
        self.scroll.lay_out(|index| {
            let row = &rows[index];
            let state = state(index, row, marks, searches, heard);
            let view = match views.get(&row.key) {
                Some(view) => {
                    view.update(cx, |view, _| view.update(row, state, width));
                    view.clone()
                }
                None => {
                    let view = RowView::new(row.clone(), state, width, shared);
                    let view = cx.new(|_| view);
                    views.insert(row.key, view.clone());
                    view
                }
            };
            let mut element = view.into_any_element();
            let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
            let natural = element.layout_as_root(space, window, cx).height;
            // Otherwise, the rows below would be between two pixels of the screen. The small
            // difference is there because `f32` isn't exact.
            let height = px((f32::from(natural) * scale - 0.01).ceil() / scale);
            if height != natural {
                let space = size(width, height).map(AvailableSpace::Definite);
                element.layout_as_root(space, window, cx);
            }
            measured.insert(index, element);
            height.into()
        });
        measured
    }

    /// What's above the rows, and the part of the view that it leaves free.
    fn cover(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<(AnyElement, Point<Pixels>)>, Range<f32>) {
        let bounds = self.bounds;
        let space = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let mut above = Vec::new();
        let mut free = bounds.top()..bounds.bottom();
        if let Some(mut button) = self.way_back(cx) {
            free.end -= button.layout_as_root(space, window, cx).height;
            above.push((button, point(bounds.left(), free.end)));
        }
        if let Some(mut label) = self.link_label() {
            let height = label.layout_as_root(space, window, cx).height;
            // What matters most is at its start.
            let top = (bounds.bottom() - height).max(bounds.top());
            // It must not cover the link.
            let is_in_the_way = self.mouse.is_some_and(|mouse| mouse.y >= top);
            if is_in_the_way {
                free.start += height;
                above.push((label, bounds.origin));
            } else {
                free.end = free.end.min(top);
                above.push((label, point(bounds.left(), top)));
            }
        }
        let inside = |y: Pixels| f32::from(y - bounds.top());
        (above, inside(free.start)..inside(free.end))
    }

    /// Looks at the last picture again. Only now, it's known what was above the questions there.
    fn look_back(&mut self, window: &Window) {
        for (question, guard) in &mut self.guards {
            if self.shared.were_buttons_covered(*question, window) {
                guard.look_away();
            }
            guard.look_back(|visible| {
                let part = visible.part.clone();
                self.shared.was_covered(visible.row, part, window)
            });
        }
    }

    /// Tells the guards what's visible of the questions, and finds out whether their buttons count.
    /// Nothing covers the `free` part of the view, which starts at `origin` in the window.
    fn guard(
        &mut self,
        origin: Point<Pixels>,
        free: &Range<f32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> HashMap<Key, Ready> {
        let questions = self.document.questions();
        self.guards
            .retain(|key, _| questions.iter().any(|(question, _)| question == key));
        let now = cx.background_executor().now();
        let below = self.shared.below_buttons();
        let palette = &self.shared.palette;
        // If it's in the background, the first click may only be there to change that.
        let is_active = window.is_window_active();
        let mut all = HashMap::new();
        let mut next: Option<Duration> = None;
        for (question, range) in questions {
            let guard = self.guards.entry(question).or_default();
            let rows = &self.document.rows()[range.clone()];
            let visible = range.clone().zip(rows).filter_map(|(index, row)| {
                let placed = self.scroll.find(index)?;
                let start = (free.start - placed.top).max(0.0);
                let end = (free.end - placed.top).min(placed.height);
                (start < end).then_some(Visible {
                    row: row.key,
                    height: placed.height,
                    space: palette.gap(row.gap).into(),
                    part: start..end,
                })
            });
            let is_free = |row: &&Placed| free.start <= row.top && row.bottom() - below <= free.end;
            let buttons = self.scroll.find(range.end - 1).filter(is_free);
            let place = buttons.map(|row| (origin.x.into(), f32::from(origin.y) + row.top));
            guard.look(place, visible, is_active, now);
            let ready = guard.ready(rows.iter().map(|row| row.key), now);
            // Nothing changes in the background, however long it takes.
            if let (Ready::Soon(rest), Some(_), true) = (ready, place, is_active) {
                next = Some(next.map_or(rest, |next| next.min(rest)));
            }
            all.insert(question, ready);
        }
        self.pause = next.map(|pause| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(pause).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        all
    }

    /// Whatever happens next, the user may not expect the buttons of a question there.
    pub(super) fn look_away(&mut self) {
        for guard in self.guards.values_mut() {
            guard.look_away();
        }
    }

    /// Whether the buttons of a question count.
    pub(super) fn ready(&self, question: Key, cx: &App) -> Ready {
        let mut questions = self.document.questions().into_iter();
        let rows = questions.find(|(key, _)| *key == question);
        let (Some((_, rows)), Some(guard)) = (rows, self.guards.get(&question)) else {
            return Ready::Unseen;
        };
        let rows = self.document.rows()[rows].iter().map(|row| row.key);
        guard.ready(rows, cx.background_executor().now())
    }

    /// Everything is where it should be now, so this looks at what follows from it.
    pub(super) fn laid_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Not before the first picture, because the app may not listen until then.
        for read in self.document.take_wanted() {
            cx.emit(Want::Read(read));
        }
        if !self.is_panel() {
            for order in self.document.see(self.visible()) {
                Self::ask_for(order, cx);
            }
            self.look_for_images(cx);
        }
        self.check_hit(window, cx);
        let has_clock = |view: &Entity<RowView>| view.read(cx).has_clock();
        let is_clock_needed = self.views.values().any(has_clock);
        if is_clock_needed && self.clock.is_none() {
            let clock = Self::every(Duration::from_secs(1), RowView::has_clock, cx);
            self.clock = Some(clock);
        } else if !is_clock_needed {
            self.clock = None;
        }
        let steps = self.views.values().filter_map(|view| view.read(cx).step());
        let step = steps.min();
        if self.step.as_ref().map(|(step, _)| *step) != step {
            self.step = step.map(|step| {
                let clock = Self::every(step, |view| view.step().is_some(), cx);
                (step, clock)
            });
        }

        let place = self.scroll.place();
        let place = place.map(|(row, share)| (self.document.rows()[row].key, share));
        // Whoever shows a panel has to get the rows that are missing.
        let last = self.scroll.placed().last().filter(|_| self.is_panel());
        let last = last.map_or(0, |row| row.index);
        let place = (place, self.is_going(), last);
        if place != self.last_place {
            self.last_place = place;
            cx.emit(Scrolled);
            if self.behind.is_some() {
                // The host may have sent this turn already.
                self.changed(cx);
            }
        }
        let first = self.scroll.placed().first().map_or(0, |row| row.index);
        let is_near = first < ROWS_LEFT || self.is_going();
        let needs_older = is_near && self.wants_older();
        // Something else may be below the mouse now.
        let is_other = self.look_below(cx);
        if needs_older || is_other {
            // Nothing may change while it's being drawn.
            cx.defer_in(window, move |this, _, cx| {
                if needs_older && this.wants_older() {
                    this.load_older(cx);
                }
                cx.notify();
            });
        }
    }

    /// Draws these rows again and again.
    fn every(
        pause: Duration,
        is_it: impl Fn(&RowView) -> bool + 'static,
        cx: &Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(pause).await;
                let drawn = this.update(cx, |this, cx| {
                    for view in this.views.values() {
                        if is_it(view.read(cx)) {
                            view.update(cx, |_, cx| cx.notify());
                        }
                    }
                });
                if drawn.is_err() {
                    return;
                }
            }
        })
    }

    /// The way back to the end, and what's waiting there.
    fn way_back(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.is_panel() || self.scroll.is_following() || self.scroll.is_end_visible() {
            return None;
        }
        let palette = &self.shared.palette;
        let has_question = self.document.question().is_some();
        let is_view_only = self.document.is_view_only();
        let label = match has_question {
            true if is_view_only => "The agent needs an answer",
            true => "The agent needs your answer",
            false if self.document.live_turn().is_some() => "Follow",
            false => "To the end",
        };
        let button = Button::new("end")
            .label(label)
            .icon(Icon::Down.in_button())
            .small()
            .tab_stop(false)
            .on_click(cx.listener(|this, _, _, cx| this.go_to_end(cx)));
        let button = match has_question && !is_view_only {
            true => button.primary(),
            false => button.outline(),
        };
        let button = div()
            .debug_selector(|| "end".into())
            .occlude()
            .rounded(palette.radius)
            .bg(palette.background)
            .shadow_md()
            .child(button);
        let row = div().w(self.bounds.size.width).flex().justify_center();
        Some(row.pb(palette.space(0.8)).child(button).into_any_element())
    }

    /// The link below the mouse, or the one that the keyboard has reached.
    fn link(&self) -> Option<&Link> {
        if let Some((_, link)) = &self.hovered {
            return Some(link);
        }
        let (key, Spot::Link(at)) = self.current? else {
            return None;
        };
        let row = &self.document.rows()[self.document.find(key)?];
        link_at(&row.content, at)
    }

    /// Where that leads.
    fn link_label(&self) -> Option<AnyElement> {
        let link = self.link()?;
        let palette = &self.shared.palette;
        let look = palette.look(Class::Small);
        let label = div()
            .debug_selector(|| "target".into())
            .max_w(relative(0.9))
            .px(palette.space(0.5))
            .py(palette.space(0.15))
            .bg(palette.background)
            .border_1()
            .border_color(palette.border)
            .rounded(palette.radius)
            .font(look.font)
            .text_size(look.size)
            .line_height(look.line)
            .text_color(look.color)
            .child(link.label());
        let row = div().w(self.bounds.size.width).flex();
        Some(row.p(palette.space(0.2)).child(label).into_any_element())
    }
}

/// Where the rows start, and how wide they are. They're in the middle of a wide window.
fn column(bounds: Bounds<Pixels>, palette: &Palette) -> (Pixels, Pixels) {
    let margin = palette.space(1.5);
    let width = (bounds.size.width - margin * 2.0).max(px(80.0));
    let width = width.min(widest(palette));
    let left = bounds.left() + ((bounds.size.width - width) / 2.0).floor();
    (left, width)
}

pub fn widest(palette: &Palette) -> Pixels {
    (palette.size * WIDEST).floor()
}

/// About how high a row is. This is only for the scroll bar.
pub fn estimate(row: &Row, width: Pixels, palette: &Palette) -> f32 {
    let look = palette.look(Class::Body);
    let line = f32::from(look.line);
    let columns = (f32::from(width) / (f32::from(look.size) * 0.5)).max(10.0);
    let lines = match &*row.content {
        Content::View(view) => view.lines(),
        content if content.is_only_images() => 0.0,
        Content::Block { block, .. } if let Kind::Table(table) = &block.kind => {
            table.rows.len() as f32 * 1.4
        }
        content => content.text().map_or(1.5, |text| {
            let text = text.text();
            let ends = text.bytes().filter(|&byte| byte == b'\n').count();
            1.0 + ends as f32 + (text.len() as f32 / columns / 2.0).floor()
        }),
    };
    let others = images::height(row, width, palette) + recordings::height(row, palette);
    lines * line + line * 0.4 + others
}

/// What the user does at the moment.
#[derive(Clone, Copy)]
struct Marks {
    selected: Option<Selected>,
    current: Option<(Key, Spot)>,
    has_keys: bool,
    pointed: Option<Pointed>,
    ready: Option<Ready>,
}

impl Transcript {
    fn marks(&self, window: &Window) -> Marks {
        Marks {
            selected: self.selected,
            current: self.current,
            has_keys: self.is_panel() && self.focus.is_focused(window),
            pointed: self.pointed,
            ready: None,
        }
    }
}

/// What somebody has looked for, here or in all conversations. There's only one of them.
#[derive(Clone, Copy)]
struct Searches<'a>(Option<&'a Finding>, Option<&'a Mentioned>);

impl<'a> Searches<'a> {
    fn new(finding: &'a Option<Box<Finding>>, mentioned: &'a Option<Box<Mentioned>>) -> Self {
        Self(finding.as_deref(), mentioned.as_deref())
    }

    /// What has to be marked in a row, and the place where the user is, if it's in there.
    fn marks(self, row: &Row) -> (Ranges, Option<Range<usize>>) {
        match self {
            Self(Some(finding), _) => finding.marks(row),
            Self(None, Some(mentioned)) => (mentioned.marks(row), None),
            Self(None, None) => Default::default(),
        }
    }

    /// Only these rows are still on the screen.
    fn keep(self, is_there: impl Fn(Key) -> bool) {
        match self {
            Self(Some(finding), _) => finding.keep(is_there),
            Self(None, Some(mentioned)) => mentioned.keep(is_there),
            Self(None, None) => {}
        }
    }
}

/// What a row shows besides its content.
fn state(
    index: usize,
    row: &Row,
    marks: Marks,
    searches: Searches,
    heard: Option<&Heard>,
) -> State {
    let current = marks.current.filter(|(key, _)| *key == row.key);
    let has_board = matches!(&*row.content, Content::View(view) if !view.boards.is_empty());
    let pointed = marks.pointed.filter(|pointed| pointed.row == row.key);
    let selected = marks.selected;
    let (found, found_now) = searches.marks(row);
    State {
        found,
        found_now,
        selected: selected.and_then(|selected| selected.part(index, &row.content)),
        current: current.map(|(_, spot)| spot),
        ready: marks.ready.unwrap_or_default(),
        has_keys: marks.has_keys && has_board,
        pointed: pointed.map(|pointed| (pointed.board, pointed.cell)),
        heard: heard
            .filter(|heard| heard.is_in(row.content.recordings()))
            .cloned(),
    }
}
