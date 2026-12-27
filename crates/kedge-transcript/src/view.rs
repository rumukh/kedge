//! The transcript as a view of GPUI.
//!
//! ```ignore
//! kedge_transcript::view::init(cx);
//! let transcript = cx.new(|cx| Transcript::new(document, source, cx));
//! cx.subscribe(&transcript, |app, transcript, want: &Want, cx| …).detach();
//! ```
//!
//! `source` shows it the chat. Whenever something in the chat has changed, call
//! [`Transcript::changed`], as often as you like: the transcript looks at the chat at most once
//! per frame. It never does anything itself, but says what the user wants with [`Want`].
//!
//! It fills the space that it gets. Don't put it into a cached view, because GPUI would draw all
//! rows again whenever one of them changes. Each row is a cached view already.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use ahp_types::{commands::ResourceReadResult, state::ChatState};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable, Theme,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
        scroll::{Scrollbar, ScrollbarHandle},
    },
    prelude::*,
    *,
};
use jiff::tz::TimeZone;

use crate::{
    contents::Read,
    document::{Change, Content, Document, Key, Models, Older, Row},
    guard::{Guard, PAUSE, Ready, Visible},
    link::{Link, Target},
    markdown::Kind,
    scroll::{Item, Scroll},
    select::{Place, Selected, Selection, Unit, length},
    spot::{Spot, spots},
    want::Want,
};

mod icon;
mod list;
mod palette;
mod passage;
mod row;
#[cfg(test)]
mod tests;

use icon::Icon;
use list::List;
use palette::{Class, Palette};
use passage::Texts;
use row::{RowView, Shared, State};

/// How often the transcript looks at the chat while it changes. Text that comes in faster would
/// only cost time.
const PACE: Duration = Duration::from_millis(16);

/// When a reply broke off, everything that's still true comes again, part by part. This is how
/// long that may take before it's shown.
const RESTART: Duration = Duration::from_millis(60);

/// How far the mouse has to move before a click becomes a selection.
const DRAG: f32 = 4.0;

/// How often the view moves while the user selects beyond its end.
const AUTO_SCROLL: Duration = Duration::from_millis(16);

/// Older turns are loaded when this many rows are left above the view.
const ROWS_LEFT: usize = 12;

/// Lines of text get hard to read if they're longer than this, as a multiple of the font's size.
const WIDEST: f32 = 54.0;

const CONTEXT: &str = "Transcript";

actions!(
    transcript,
    [
        /// Copies what's selected.
        Copy,
        SelectAll,
        /// Leaves whatever the keyboard has reached, or the selection.
        Leave,
        LineUp,
        LineDown,
        PageUp,
        PageDown,
        Start,
        End,
        PreviousPrompt,
        NextPrompt,
        /// Goes to the next thing that can be opened or pressed.
        NextSpot,
        PreviousSpot,
        /// Opens or presses that.
        Press,
    ]
);

/// Call this once, when the app starts.
pub fn init(cx: &mut App) {
    let context = Some(CONTEXT);
    let (copy, all) = match cfg!(target_os = "macos") {
        true => ("cmd-c", "cmd-a"),
        false => ("ctrl-c", "ctrl-a"),
    };
    cx.bind_keys([
        KeyBinding::new(copy, Copy, context),
        KeyBinding::new(all, SelectAll, context),
        KeyBinding::new("escape", Leave, context),
        KeyBinding::new("up", LineUp, context),
        KeyBinding::new("down", LineDown, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", Start, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("alt-up", PreviousPrompt, context),
        KeyBinding::new("alt-down", NextPrompt, context),
        KeyBinding::new("tab", NextSpot, context),
        KeyBinding::new("shift-tab", PreviousSpot, context),
        KeyBinding::new("enter", Press, context),
        KeyBinding::new("space", Press, context),
    ]);
}

/// Shows the chat as it is now to a function. It doesn't call the function if there's no chat.
pub type Source = Rc<dyn Fn(&App, &mut dyn FnMut(&ChatState))>;

pub struct Transcript {
    source: Source,
    document: Document,
    scroll: Scroll<Key>,
    shared: Rc<Shared>,
    /// The rows on the screen.
    views: HashMap<Key, Entity<RowView>>,
    selection: Option<Selection>,
    /// The same for the rows as they are now.
    selected: Option<Selected>,
    press: Option<PressedMouse>,
    /// The link below the mouse.
    hovered: Option<(Key, usize)>,
    /// What the keyboard has reached.
    current: Option<(Key, Spot)>,
    /// One for each question that waits for an answer.
    guards: HashMap<Key, Guard<Key>>,
    /// Whether the user works in this window.
    is_active: bool,
    bar: Bar,
    bounds: Bounds<Pixels>,
    focus: FocusHandle,
    last_look: Option<Instant>,
    has_waited: bool,
    /// Whether there was a way back to the end the last time.
    was_away: bool,
    next_look: Option<Task<()>>,
    clock: Option<Task<()>>,
    /// Until the buttons of a question count.
    pause: Option<Task<()>>,
    auto_scroll: Option<Task<()>>,
    _theme: Subscription,
    /// It's there as soon as there's a window.
    blur: Option<Subscription>,
}

struct PressedMouse {
    at: Point<Pixels>,
    /// Where it is now.
    now: Point<Pixels>,
    spot: Option<(Key, Spot)>,
    is_selecting: bool,
}

impl EventEmitter<Want> for Transcript {}

impl Focusable for Transcript {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Transcript {
    /// `document` can be made on another thread, which is a good idea for a long chat. If the
    /// chat has changed in the meantime, that doesn't matter.
    pub fn new(document: Document, source: Source, cx: &mut Context<Self>) -> Self {
        let shared = Rc::new(Shared {
            palette: Palette::new(cx),
            texts: Texts::default(),
            transcript: cx.weak_entity(),
            zone: TimeZone::system(),
        });
        let margin = f32::from(shared.palette.space(1.5));
        let mut transcript = Self {
            source,
            document: Document::default(),
            // Every row begins with some space.
            scroll: Scroll::new((0.0, margin)),
            shared,
            views: HashMap::new(),
            selection: None,
            selected: None,
            press: None,
            hovered: None,
            current: None,
            guards: HashMap::new(),
            is_active: false,
            bar: Bar::default(),
            bounds: Bounds::default(),
            focus: cx.focus_handle().tab_stop(true),
            last_look: None,
            has_waited: false,
            was_away: false,
            next_look: None,
            clock: None,
            pause: None,
            auto_scroll: None,
            _theme: cx.observe_global::<Theme>(Self::theme_changed),
            blur: None,
        };
        let all = Change {
            old: 0..0,
            new: document.rows().len(),
        };
        transcript.document = document;
        transcript.apply(&[all], cx);
        transcript.look(cx);
        transcript
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        let palette = Palette::new(cx);
        if palette == self.shared.palette {
            return;
        }
        self.shared = Rc::new(Shared {
            palette,
            texts: Texts::default(),
            transcript: cx.weak_entity(),
            zone: self.shared.zone.clone(),
        });
        self.views.clear();
        self.scroll.forget_heights();
        cx.notify();
    }

    /// The chat may be different now.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        if self.next_look.is_some() {
            return;
        }
        let now = cx.background_executor().now();
        let since = self
            .last_look
            .map(|last| now.saturating_duration_since(last));
        match since.map_or(Duration::ZERO, |since| PACE.saturating_sub(since)) {
            Duration::ZERO => self.look(cx),
            rest => self.look_after(rest, cx),
        }
    }

    fn look_after(&mut self, pause: Duration, cx: &mut Context<Self>) {
        self.next_look = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(pause).await;
            let _ = this.update(cx, |this, cx| {
                this.next_look = None;
                this.look(cx);
            });
        }));
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let mut changes = None;
        source(cx, &mut |chat| {
            if self.has_waited || !self.document.is_starting_again(chat) {
                changes = Some(self.document.update(chat));
            }
        });
        let Some(changes) = changes else {
            if !self.has_waited {
                self.has_waited = true;
                self.look_after(RESTART, cx);
            }
            return;
        };
        self.has_waited = false;
        self.last_look = Some(cx.background_executor().now());
        self.apply(&changes, cx);
    }

    /// Something has changed in the document.
    fn apply(&mut self, changes: &[Change], cx: &mut Context<Self>) {
        if changes.is_empty() {
            return;
        }
        let rows = self.document.rows();
        let palette = &self.shared.palette;
        let width = column(self.bounds, palette).1;
        self.scroll.change(changes, |index| {
            let row = &rows[index];
            Item {
                key: row.key,
                height: estimate(row, width, palette),
                is_content: !matches!(&*row.content, Content::Older(_)),
            }
        });
        // Whoever has seen a question hasn't seen it as it is now.
        for (question, rows) in self.document.questions() {
            let is_in = |change: &Change| {
                change.old.start < rows.end && rows.start < change.old.start + change.new
            };
            if changes.iter().any(is_in) {
                self.guards.remove(&question);
            }
        }
        self.selection_changed(cx);
        cx.notify();
    }

    /// A content has been loaded, see [`Want::Read`].
    pub fn loaded(
        &mut self,
        read: &Read,
        result: Result<ResourceReadResult, String>,
        cx: &mut Context<Self>,
    ) {
        let changes = self.document.loaded(read, result);
        self.apply(&changes, cx);
    }

    /// Something that the user wanted didn't work, and this is why. If it worked, the chat says
    /// so by itself.
    pub fn failed(&mut self, want: &Want, problem: String, cx: &mut Context<Self>) {
        let changes = match want {
            Want::LoadOlder { .. } => self.document.older(Older::Failed(problem)),
            Want::Read(read) => self.document.loaded(read, Err(problem)),
            want => match want.wish() {
                Some((id, wish)) => self.document.sent(id, wish, Some(problem)),
                None => return,
            },
        };
        self.apply(&changes, cx);
    }

    /// The names of models by their IDs.
    pub fn set_models(&mut self, models: Models, cx: &mut Context<Self>) {
        let changes = self.document.set_models(models);
        self.apply(&changes, cx);
    }

    /// Opens or closes what a row stands for, as a click does.
    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        self.act(key, Spot::Toggle, cx);
    }

    /// Shows the end, and follows it from now on. Call this when the user sends a prompt.
    pub fn go_to_end(&mut self, cx: &mut Context<Self>) {
        self.scroll.go_to_end();
        cx.notify();
    }

    /// Stops the agent, if it's working.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(turn) = self.document.live_turn() {
            let turn = turn.to_owned();
            self.decide(Want::Stop { turn }, cx);
        }
    }

    fn decide(&mut self, want: Want, cx: &mut Context<Self>) {
        if let Some((id, wish)) = want.wish() {
            let changes = self.document.sent(id, wish, None);
            self.apply(&changes, cx);
        }
        cx.emit(want);
    }

    /// The user has clicked or pressed something.
    fn act(&mut self, key: Key, spot: Spot, cx: &mut Context<Self>) {
        // It was the end of a selection.
        if self.press.as_ref().is_some_and(|press| press.is_selecting) {
            return;
        }
        let Some(index) = self.document.find(key) else {
            return;
        };
        let content = self.document.rows()[index].content.clone();
        match (spot, &*content) {
            (Spot::Toggle, _) => {
                self.scroll.hold(self.document.held_by(index));
                let changes = self.document.toggle(key);
                self.apply(&changes, cx);
            }
            (Spot::Link(at), content) => {
                if let Some(target) = link_at(content, at) {
                    cx.emit(Want::Open(target));
                }
            }
            (Spot::Approve | Spot::Deny, Content::Choice(choice)) => {
                if !choice.is_open() || self.ready(key, cx) != Ready::Now {
                    return;
                }
                let (turn, call) = (choice.turn.clone(), choice.call.clone());
                let want = match spot {
                    Spot::Approve => Want::Approve { turn, call },
                    _ => Want::Deny { turn, call },
                };
                self.decide(want, cx);
            }
            (Spot::Resume, Content::Failure(failure)) => {
                let turn = failure.turn.clone();
                self.decide(Want::Resume { turn }, cx);
            }
            (Spot::SignIn, _) => cx.emit(Want::SignIn),
            (Spot::Stop, _) => self.stop(cx),
            (Spot::LoadOlder, _) => self.load_older(cx),
            (Spot::Approve | Spot::Deny | Spot::Resume, _) => {}
        }
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(cursor) = self.document.older_cursor() else {
            return;
        };
        let cursor = cursor.to_owned();
        let changes = self.document.older(Older::Loading);
        self.apply(&changes, cx);
        cx.emit(Want::LoadOlder { cursor });
    }

    /// Whether the buttons of a question count.
    fn ready(&self, question: Key, cx: &App) -> Ready {
        let mut questions = self.document.questions().into_iter();
        let rows = questions.find(|(key, _)| *key == question);
        match (rows, self.guards.get(&question)) {
            _ if !self.is_active => Ready::Soon(PAUSE),
            (Some((_, rows)), Some(guard)) => {
                let rows = self.document.rows()[rows].iter().map(|row| row.key);
                guard.ready(rows, cx.background_executor().now())
            }
            _ => Ready::Unseen,
        }
    }

    /// Finds out which rows are visible, and returns them with their places.
    fn lay_out(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(AnyElement, Point<Pixels>)> {
        self.bounds = bounds;
        let (left, width) = column(bounds, &self.shared.palette);
        self.scroll.resize(width.into(), bounds.size.height.into());
        if let Some(position) = self.bar.wanted(bounds, self.scroll.total()) {
            self.scroll.set_position(position);
        }

        self.is_active = window.is_window_active();
        let questions = self.document.questions();
        let ready = questions
            .iter()
            .map(|(key, _)| (*key, self.ready(*key, cx)));
        let ready: HashMap<Key, Ready> = ready.collect();
        let rows = self.document.rows();
        let mut fresh: HashMap<usize, AnyElement> = HashMap::new();
        let selected = self.selected;
        let (views, shared, current) = (&mut self.views, &self.shared, self.current);
        let state = |index: usize| state(index, &rows[index], selected, current, &ready);
        let placed = self.scroll.lay_out(|index| {
            let row = &rows[index];
            let view = match views.get(&row.key) {
                Some(view) => {
                    view.update(cx, |view, _| view.update(row, state(index), width));
                    view.clone()
                }
                None => {
                    let view = RowView::new(row.clone(), state(index), width, shared);
                    let view = cx.new(|_| view);
                    views.insert(row.key, view.clone());
                    view
                }
            };
            let mut element = view.into_any_element();
            let space = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
            let height = element.layout_as_root(space, window, cx).height;
            fresh.insert(index, element);
            // Otherwise, the rows below would be between two pixels of the screen.
            let scale = window.scale_factor();
            (f32::from(height) * scale).ceil() / scale
        });
        let placed = placed.to_vec();

        let elements = placed.iter().map(|placed| {
            let element = fresh.remove(&placed.index).unwrap_or_else(|| {
                let row = &rows[placed.index];
                // If it's there already, it knows its state.
                let view = views.entry(row.key).or_insert_with(|| {
                    let view = RowView::new(row.clone(), state(placed.index), width, shared);
                    cx.new(|_| view)
                });
                let (style, height) = (StyleRefinement::default(), px(placed.height));
                let mut element = match &*row.content {
                    // Whether its buttons count depends on more than the row.
                    Content::Choice(_) => {
                        view.update(cx, |view, _| view.update(row, state(placed.index), width));
                        view.clone().into_any_element()
                    }
                    _ => view
                        .clone()
                        .cached(style.w(width).h(height))
                        .into_any_element(),
                };
                element.layout_as_root(
                    size(width, height).map(AvailableSpace::Definite),
                    window,
                    cx,
                );
                element
            });
            let top = window.pixel_snap(bounds.top() + px(placed.top));
            (element, point(left, top))
        });
        let elements = elements.collect();
        let is_there: Vec<Key> = placed.iter().map(|placed| rows[placed.index].key).collect();
        self.views.retain(|key, _| is_there.contains(key));
        self.shared.texts.keep(|key| is_there.contains(&key));
        self.bar
            .update(bounds, self.scroll.position(), self.scroll.total());
        elements
    }

    /// Everything is where it should be now, so this looks at what follows from it.
    fn laid_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guard(cx);
        // Not before the first picture, because the app may not listen until then.
        for read in self.document.take_wanted() {
            cx.emit(Want::Read(read));
        }
        let has_clock = |view: &Entity<RowView>| view.read(cx).has_clock();
        let is_clock_needed = self.views.values().any(has_clock);
        if is_clock_needed && self.clock.is_none() {
            self.clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, Self::tick).is_err() {
                        return;
                    }
                }
            }));
        } else if !is_clock_needed {
            self.clock = None;
        }

        let first = self
            .scroll
            .placed()
            .first()
            .map_or(0, |placed| placed.index);
        let needs_older = first < ROWS_LEFT && self.document.wants_older().is_some();
        let is_away = !self.scroll.is_following() && !self.scroll.is_end_visible();
        if needs_older || is_away != self.was_away {
            // Nothing may change while it's being drawn.
            cx.defer_in(window, move |this, _, cx| {
                if needs_older && this.document.wants_older().is_some() {
                    this.load_older(cx);
                }
                cx.notify();
            });
        }
    }

    /// Tells the guards what's visible of the questions.
    fn guard(&mut self, cx: &mut Context<Self>) {
        let questions = self.document.questions();
        self.guards
            .retain(|key, _| questions.iter().any(|(question, _)| question == key));
        let now = cx.background_executor().now();
        let end = self.scroll.height();
        let mut next: Option<Duration> = None;
        for (question, range) in questions {
            let guard = self.guards.entry(question).or_default();
            if !self.is_active {
                // The first click may only be there to bring the window to the front.
                guard.look_away();
                continue;
            }
            let visible = range.clone().filter_map(|index| {
                let placed = self.scroll.find(index)?;
                let visible = Visible {
                    top: placed.top >= 0.0,
                    bottom: placed.bottom() <= end + 1.0,
                };
                Some((self.document.rows()[index].key, visible))
            });
            let buttons = self.scroll.find(range.end - 1);
            let buttons = buttons.filter(|row| row.top >= 0.0 && row.bottom() <= end + 1.0);
            guard.look(buttons.map(|row| row.top), visible, now);
            let rows = self.document.rows()[range].iter().map(|row| row.key);
            if let (Ready::Soon(rest), Some(_)) = (guard.ready(rows, now), buttons) {
                next = Some(next.map_or(rest, |next| next.min(rest)));
            }
        }
        self.pause = next.map(|pause| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(pause).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// A second has passed.
    fn tick(&mut self, cx: &mut Context<Self>) {
        for view in self.views.values() {
            if view.read(cx).has_clock() {
                view.update(cx, |_, cx| cx.notify());
            }
        }
    }

    /// The rows show what's selected, and what the keyboard has reached.
    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection.as_ref();
        self.selected = selection.and_then(|selection| selection.resolve(&self.document));
        self.show_states(cx);
    }

    fn show_states(&mut self, cx: &mut Context<Self>) {
        for placed in self.scroll.placed() {
            let Some(row) = self.document.rows().get(placed.index) else {
                continue;
            };
            // Buttons are drawn again anyway.
            if matches!(&*row.content, Content::Choice(_)) {
                cx.notify();
                continue;
            }
            if let Some(view) = self.views.get(&row.key) {
                let state = state(
                    placed.index,
                    row,
                    self.selected,
                    self.current,
                    &HashMap::new(),
                );
                view.update(cx, |view, cx| view.set_state(state, cx));
            }
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        base::GlobalState::suppress_text_selection(cx);
        self.set_current(None, cx);
        let spot = self
            .link_below(event.position)
            .map(|(key, at)| (key, Spot::Link(at)));
        let mut is_selecting = event.click_count > 1;
        if let Some((key, at)) = self.shared.texts.nearest(event.position) {
            let place = Place { key, at };
            let unit = match event.click_count {
                1 => Unit::Character,
                2 => Unit::Word,
                _ => Unit::Line,
            };
            match &mut self.selection {
                Some(selection) if event.modifiers.shift => {
                    selection.extend(place);
                    is_selecting = true;
                }
                selection => *selection = Some(Selection::new(&self.document, place, unit)),
            }
        }
        self.press = Some(PressedMouse {
            at: event.position,
            now: event.position,
            spot,
            is_selecting,
        });
        self.selection_changed(cx);
    }

    /// `is_here` says whether the mouse is above the list, and above nothing else that covers it.
    fn mouse_move(&mut self, event: &MouseMoveEvent, is_here: bool, cx: &mut Context<Self>) {
        let Some(press) = &mut self.press else {
            let hovered = match is_here {
                true => self.link_below(event.position),
                false => None,
            };
            if hovered != self.hovered {
                self.hovered = hovered;
                cx.notify();
            }
            return;
        };
        if !event.dragging() {
            // The button was released somewhere else.
            self.press = None;
            self.auto_scroll = None;
            return;
        }
        press.now = event.position;
        let moved = event.position - press.at;
        press.is_selecting |= f32::from(moved.x).hypot(f32::from(moved.y)) >= DRAG;
        if press.is_selecting {
            self.extend_selection(cx);
            self.scroll_while_selecting(cx);
        }
    }

    fn extend_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(press), Some(selection)) = (&self.press, &mut self.selection) else {
            return;
        };
        let (top, bottom) = (self.bounds.top(), self.bounds.bottom());
        let position = point(press.now.x, press.now.y.clamp(top, bottom));
        if let Some((key, at)) = self.shared.texts.nearest(position) {
            selection.extend(Place { key, at });
            self.selection_changed(cx);
        }
    }

    /// Moves the view while the mouse is above or below it.
    fn scroll_while_selecting(&mut self, cx: &mut Context<Self>) {
        if self.outside() == 0.0 {
            self.auto_scroll = None;
        } else if self.auto_scroll.is_none() {
            self.auto_scroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTO_SCROLL).await;
                    let moved = this.update(cx, |this, cx| {
                        this.scroll_by(px((this.outside() / 4.0).clamp(-40.0, 40.0)), cx);
                        this.extend_selection(cx);
                    });
                    if moved.is_err() {
                        return;
                    }
                }
            }));
        }
    }

    /// How far the pressed mouse is below the view. It's negative above it.
    fn outside(&self) -> f32 {
        self.press.as_ref().map_or(0.0, |press| {
            let above = f32::from(press.now.y - self.bounds.top()).min(0.0);
            above + f32::from(press.now.y - self.bounds.bottom()).max(0.0)
        })
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        self.auto_scroll = None;
        let Some(press) = self.press.take() else {
            return;
        };
        let link = self
            .link_below(event.position)
            .map(|(key, at)| (key, Spot::Link(at)));
        if let Some((key, spot)) = press
            .spot
            .filter(|_| !press.is_selecting && link == press.spot)
        {
            self.act(key, spot, cx);
        }
    }

    fn link_below(&self, position: Point<Pixels>) -> Option<(Key, usize)> {
        let top = f32::from(position.y - self.bounds.top());
        let mut placed = self.scroll.placed().iter();
        let row = placed.find(|row| row.top <= top && top < row.bottom())?;
        let row = &self.document.rows()[row.index];
        let at = self.shared.texts.exact(row.key, position)?;
        let (start, _) = find_link(&row.content, at)?;
        Some((row.key, start))
    }

    fn is_on_link(&self) -> bool {
        self.hovered.is_some()
    }

    /// The height of a line of text.
    fn line(&self) -> Pixels {
        self.shared.palette.look(Class::Body).line
    }

    /// Moves the view. A positive distance shows what's further down.
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        self.scroll.scroll_by(distance.into());
        cx.notify();
    }

    fn set_current(&mut self, current: Option<(Key, Spot)>, cx: &mut Context<Self>) {
        if self.current == current {
            return;
        }
        self.current = current;
        if let Some((key, _)) = current
            && let Some(index) = self.document.find(key)
        {
            self.scroll.reveal(index);
        }
        self.show_states(cx);
        cx.notify();
    }

    /// The next thing that can be opened or pressed, or the one before.
    fn neighbour(&self, is_next: bool) -> Option<(Key, Spot)> {
        let rows = self.document.rows();
        let spots_of = |index: usize| {
            let row = &rows[index];
            spots(&row.content).into_iter().map(|spot| (row.key, spot))
        };
        let here = self
            .current
            .and_then(|(key, spot)| Some((self.document.find(key)?, spot)));
        let Some((row, spot)) = here else {
            // It starts with what's visible. A question is more important than everything else.
            let question = self
                .document
                .questions()
                .first()
                .map(|(_, range)| range.end - 1);
            let mut visible = self.scroll.placed().iter().map(|placed| placed.index);
            let mut visible = question.into_iter().chain(visible.by_ref());
            return visible.find_map(|index| spots_of(index).next());
        };
        let mut all: Vec<(Key, Spot)> = spots_of(row).collect();
        let at = all.iter().position(|(_, it)| *it == spot)?;
        if is_next {
            let rest = all.drain(at + 1..).next();
            rest.or_else(|| (row + 1..rows.len()).find_map(|index| spots_of(index).next()))
        } else {
            let before = all[..at].last().copied();
            before.or_else(|| (0..row).rev().find_map(|index| spots_of(index).next_back()))
        }
    }

    fn copy_text(&self, text: String, cx: &mut App) {
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Copies all of a piece of code.
    fn copy_box(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(first) = self.document.find(key) else {
            return;
        };
        let last = self.document.end_of_box(first);
        let end = length(&self.document.rows()[last].content);
        let selected = Selected {
            start: (first, 0),
            end: (last, end),
        };
        self.copy_text(selected.copy(&self.document), cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected {
            Some(selected) => self.copy_text(selected.copy(&self.document), cx),
            None => cx.propagate(),
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = Selection::all(&self.document);
        self.selection_changed(cx);
    }

    fn leave(&mut self, _: &Leave, _: &mut Window, cx: &mut Context<Self>) {
        if self.current.is_some() {
            self.set_current(None, cx);
        } else if self.selected.is_some() {
            self.selection = None;
            self.selection_changed(cx);
        } else {
            cx.propagate();
        }
    }

    fn go_to_prompt(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let top = self.scroll.placed().iter().find(|placed| placed.top >= 0.0);
        let Some(top) = top.or(self.scroll.placed().last()) else {
            return;
        };
        // The one at the top is where the user is already.
        let (here, is_at_top) = (top.index, top.top < 40.0);
        let mut prompts = self.document.prompts();
        let prompt = match is_next {
            true => prompts.find(|&prompt| prompt > here || prompt == here && !is_at_top),
            false => prompts.rfind(|&prompt| prompt < here),
        };
        match prompt {
            Some(prompt) => self.scroll.go_to(prompt),
            None if is_next => self.scroll.go_to_end(),
            None => return,
        }
        cx.notify();
    }

    fn go_to_spot(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.neighbour(is_next) {
            Some(spot) => self.set_current(Some(spot), cx),
            None => {
                self.set_current(None, cx);
                match is_next {
                    true => window.focus_next(cx),
                    false => window.focus_prev(cx),
                }
            }
        }
    }

    /// The way back to the end, and what's waiting there.
    fn way_back(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.was_away {
            return None;
        }
        let palette = &self.shared.palette;
        let label = match self.document.question() {
            Some(_) => "The agent needs your answer",
            None if self.document.live_turn().is_some() => "Follow",
            None => "To the end",
        };
        let button = Button::new("end")
            .label(label)
            .icon(Icon::Down.in_button())
            .small()
            .tab_stop(false)
            .on_click(cx.listener(|this, _, _, cx| this.go_to_end(cx)));
        let button = match self.document.question() {
            Some(_) => button.warning(),
            None => button.outline(),
        };
        let place = div()
            .absolute()
            .bottom(palette.space(0.8))
            .left_0()
            .right_0();
        let button = div()
            .debug_selector(|| "end".into())
            .occlude()
            .rounded(palette.radius)
            .bg(palette.background)
            .shadow_md()
            .child(button);
        Some(place.flex().justify_center().child(button))
    }

    /// What a click with the right button offers.
    fn menu(&self, menu: PopupMenu) -> PopupMenu {
        let has_selection = self.selected.is_some();
        let mut menu = menu.action_context(self.focus.clone()).menu_with_enable(
            "Copy",
            Box::new(Copy),
            has_selection,
        );
        if let Some(link) = self.hovered.and_then(|(key, at)| self.link(key, at)) {
            let address = link.target.describe();
            let copy = PopupMenuItem::new("Copy link").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
            });
            menu = menu.item(copy);
        }
        menu.menu("Select all", Box::new(SelectAll))
    }

    fn link(&self, key: Key, at: usize) -> Option<&Link> {
        let row = &self.document.rows()[self.document.find(key)?];
        find_link(&row.content, at).map(|(_, link)| link)
    }

    /// Where the link below the mouse leads, or the one that the keyboard has reached.
    fn link_target(&self) -> Option<impl IntoElement> {
        let by_keyboard = self.current.and_then(|(key, spot)| match spot {
            Spot::Link(at) => Some((key, at)),
            _ => None,
        });
        let (key, at) = self.hovered.or(by_keyboard)?;
        let link = self.link(key, at)?;
        let mut text = link.target.describe();
        if !link.title.is_empty() {
            text = format!("{text} – {}", link.title);
        }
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
            .rounded_tr(palette.radius)
            .font(look.font)
            .text_size(look.size)
            .line_height(look.line)
            .text_color(look.color)
            .child(text);
        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .flex()
                .child(label),
        )
    }
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.blur.is_none() {
            let focus = self.focus.clone();
            let leave = |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                this.set_current(None, cx);
            };
            self.blur = Some(cx.on_blur(&focus, window, leave));
        }
        self.was_away = !self.scroll.is_following() && !self.scroll.is_end_visible();
        div()
            .id("transcript")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(cx.theme().background)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::leave))
            .on_action(
                cx.listener(|this, _: &LineUp, _, cx| this.scroll_by(this.line() * -2.0, cx)),
            )
            .on_action(
                cx.listener(|this, _: &LineDown, _, cx| this.scroll_by(this.line() * 2.0, cx)),
            )
            .on_action(cx.listener(|this, _: &PageUp, _, cx| {
                this.scroll_by(this.bounds.size.height * -0.9, cx);
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| {
                this.scroll_by(this.bounds.size.height * 0.9, cx);
            }))
            .on_action(cx.listener(|this, _: &Start, _, cx| {
                this.scroll.go_to(0);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &End, _, cx| this.go_to_end(cx)))
            .on_action(cx.listener(|this, _: &PreviousPrompt, _, cx| this.go_to_prompt(false, cx)))
            .on_action(cx.listener(|this, _: &NextPrompt, _, cx| this.go_to_prompt(true, cx)))
            .on_action(cx.listener(|this, _: &NextSpot, window, cx| {
                this.go_to_spot(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousSpot, window, cx| {
                this.go_to_spot(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Press, _, cx| match this.current {
                Some((key, spot)) => this.act(key, spot, cx),
                None => cx.propagate(),
            }))
            .child(List::new(cx.entity()))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(14.0))
                    .child(Scrollbar::vertical(&self.bar)),
            )
            .children(self.way_back(cx))
            .children(self.link_target())
            .context_menu({
                let transcript = cx.weak_entity();
                move |menu, _, cx| match transcript.upgrade() {
                    Some(transcript) => transcript.read(cx).menu(menu),
                    None => menu,
                }
            })
    }
}

/// Where the rows start, and how wide they are. They're in the middle of a wide window.
fn column(bounds: Bounds<Pixels>, palette: &Palette) -> (Pixels, Pixels) {
    let margin = palette.space(1.5);
    let width = (bounds.size.width - margin * 2.0).max(px(80.0));
    let width = width.min(palette.size * WIDEST).floor();
    let left = bounds.left() + ((bounds.size.width - width) / 2.0).floor();
    (left, width)
}

/// About how high a row is. This is only for the scroll bar.
fn estimate(row: &Row, width: Pixels, palette: &Palette) -> f32 {
    let look = palette.look(Class::Body);
    let line = f32::from(look.line);
    let columns = (f32::from(width) / (f32::from(look.size) * 0.5)).max(10.0);
    let lines = match &*row.content {
        Content::Block { block, .. } if let Kind::Table(table) = &block.kind => {
            table.rows.len() as f32 * 1.4
        }
        content => content.text().map_or(1.5, |text| {
            let text = text.text();
            let ends = text.bytes().filter(|&byte| byte == b'\n').count();
            1.0 + ends as f32 + (text.len() as f32 / columns / 2.0).floor()
        }),
    };
    lines * line + line * 0.4
}

/// What a row shows besides its content.
fn state(
    index: usize,
    row: &Row,
    selected: Option<Selected>,
    current: Option<(Key, Spot)>,
    ready: &HashMap<Key, Ready>,
) -> State {
    State {
        selected: selected.and_then(|selected| selected.part(index, &row.content)),
        current: current
            .filter(|(key, _)| *key == row.key)
            .map(|(_, spot)| spot),
        ready: ready.get(&row.key).copied().unwrap_or_default(),
    }
}

/// The link at a place in the text of a row, and where it starts.
fn find_link(content: &Content, at: usize) -> Option<(usize, &Link)> {
    if let Content::Block { block, .. } = content
        && let Kind::Table(table) = &block.kind
    {
        let mut cells = table.cells();
        let cell = cells.find(|cell| cell.start <= at && at < cell.end())?;
        let link = cell.text.link_at(at - cell.start)?;
        return Some((cell.start + link.shown.start, link));
    }
    let link = content.text()?.link_at(at)?;
    Some((link.shown.start, link))
}

fn link_at(content: &Content, at: usize) -> Option<Target> {
    find_link(content, at).map(|(_, link)| link.target.clone())
}

/// What the scroll bar knows. It isn't a part of the transcript, because it asks while that's
/// being drawn.
#[derive(Clone, Default)]
struct Bar(Rc<RefCell<BarState>>);

#[derive(Default)]
struct BarState {
    bounds: Bounds<Pixels>,
    position: f64,
    total: f64,
    /// The height of everything when the user began to move the bar. Heights that become known
    /// in the meantime would let it jump away from the mouse.
    dragged: Option<f64>,
    wanted: Option<f64>,
}

impl Bar {
    fn update(&self, bounds: Bounds<Pixels>, position: f64, total: f64) {
        let mut state = self.0.borrow_mut();
        (state.bounds, state.position, state.total) = (bounds, position, total);
    }

    /// Where the user has moved it since the last time.
    fn wanted(&self, bounds: Bounds<Pixels>, total: f64) -> Option<f64> {
        let mut state = self.0.borrow_mut();
        let wanted = state.wanted.take()?;
        let height = f64::from(f32::from(bounds.size.height));
        let before = state.dragged.unwrap_or(state.total);
        let range = (before - height).max(1.0);
        Some(wanted / range * (total - height).max(0.0))
    }
}

impl ScrollbarHandle for Bar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().bounds
    }

    fn offset(&self) -> Point<Pixels> {
        let state = self.0.borrow();
        let height = f64::from(f32::from(state.bounds.size.height));
        let share = state.position / (state.total - height).max(1.0);
        let total = state.dragged.unwrap_or(state.total);
        point(px(0.0), px(-(share * (total - height).max(0.0)) as f32))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.0.borrow_mut().wanted = Some(-f64::from(f32::from(offset.y)));
    }

    fn content_size(&self) -> Size<Pixels> {
        let state = self.0.borrow();
        let total = state.dragged.unwrap_or(state.total);
        size(state.bounds.size.width, px(total as f32))
    }

    fn start_drag(&self) {
        let mut state = self.0.borrow_mut();
        state.dragged = Some(state.total);
    }

    fn end_drag(&self) {
        self.0.borrow_mut().dragged = None;
    }
}
