//! The transcript as a view of GPUI.
//!
//! ```ignore
//! sepulkit_transcript::view::init(cx);
//! let transcript = cx.new(|cx| Transcript::new(document, source, cx));
//! cx.subscribe(&transcript, |app, transcript, want: &Want, cx| …).detach();
//! ```
//!
//! `source` shows it the chat. Whenever something in the chat has changed, call
//! [`Transcript::changed`], as often as you like: the transcript looks at the chat at most once
//! per frame. It never does anything itself, but says what the user wants with [`Want`].
//!
//! Before a restart, [`Transcript::position`] says where the user is, and afterwards
//! [`Transcript::go_to`] goes back there. [`Transcript::go_to_mention`] leads to what a search in all
//! conversations has found.
//!
//! It fills the space that it gets. Don't put it into a cached view, because GPUI would draw all
//! rows again whenever one of them changes. Each row is a cached view already.
//!
//! It can also show something else than a chat, such as the panel of an extension: see
//! [`Transcript::of_rows`].

use std::{
    collections::HashMap,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use ahp_types::{commands::ResourceReadResult, state::ChatState};
use gpui_kit::{
    component::{ActiveTheme, Theme, menu::ContextMenuExt, scroll::Scrollbar},
    prelude::*,
    *,
};
use sepulkit_link::{changes::Undid, memory};

use crate::{
    contents::{self, Read},
    document::{Change, Content, Document, Key, Mention, Models, Older, Position, Row},
    drawings::{self, Order, Painters, Subject},
    guard::{Guard, Presses, Ready},
    link::Link,
    parts::{Entry, Part, Sheet, View},
    recording::Heard,
    scroll::{Item, Scroll},
    select::{Selected, Selection},
    spot::{self, Spot},
    undo,
    want::Want,
};

mod album;
mod bar;
mod board;
mod find;
pub mod icon;
mod images;
mod keys;
mod layout;
mod list;
mod mention;
mod mouse;
mod palette;
pub mod parts;
mod passage;
mod recordings;
mod row;
#[cfg(test)]
mod tests;

use album::Album;
use bar::Bar;
use board::Pointed;
use find::Finding;
pub use find::{Progress, Progressed};
use layout::{estimate, widest};
use list::List;
use mention::Mentioned;
use mouse::{PressedMouse, link_at};
use palette::Class;
use parts::Controls;
use row::{RowView, Shared};

/// How often the transcript looks at the chat while it changes. Text that comes in faster would
/// only cost time.
const PACE: Duration = Duration::from_millis(16);

/// If a look takes long, it comes less often: this many times as long. So there's always time for
/// what the user does.
const SHARE: u32 = 4;

/// When a reply broke off, everything that's still true comes again, part by part. This is how
/// long that may take before it's shown.
const RESTART: Duration = Duration::from_millis(60);

/// How long the rows stay as they are while the turn that the user reads is loaded once more.
const LONGEST_LOAD: Duration = Duration::from_secs(10);

const CONTEXT: &str = "Transcript";

/// The same for a panel where the arrows and other keys can mean something else.
const WITH_KEYS: &str = "Transcript keys";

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
        /// Goes back or on in the recording that the keyboard has reached.
        Earlier,
        Later,
    ]
);

/// Call this once, when the app starts.
pub fn init(cx: &mut App) {
    let context = Some(CONTEXT);
    let without_keys = Some("Transcript && !keys");
    let (copy, all) = match cfg!(target_os = "macos") {
        true => ("cmd-c", "cmd-a"),
        false => ("ctrl-c", "ctrl-a"),
    };
    cx.bind_keys([
        KeyBinding::new(copy, Copy, context),
        KeyBinding::new(all, SelectAll, context),
        KeyBinding::new("escape", Leave, context),
        KeyBinding::new("up", LineUp, without_keys),
        KeyBinding::new("down", LineDown, without_keys),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("home", Start, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("alt-up", PreviousPrompt, context),
        KeyBinding::new("alt-down", NextPrompt, context),
        KeyBinding::new("tab", NextSpot, context),
        KeyBinding::new("shift-tab", PreviousSpot, context),
        KeyBinding::new("enter", Press, without_keys),
        KeyBinding::new("space", Press, without_keys),
        KeyBinding::new("left", Earlier, without_keys),
        KeyBinding::new("right", Later, without_keys),
    ]);
}

/// Shows the chat as it is now to a function. It doesn't call the function if there's no chat.
pub type Source = Rc<dyn Fn(&App, &mut dyn FnMut(&ChatState))>;

/// For what it counts if the user allows everything in a question.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    Session,
    /// An automation has started this session, and it has no other runs, or the next one asks again.
    Run,
    /// The same, but it's also for all other runs of that automation, now and later.
    AllRuns,
}

pub struct Transcript {
    source: Source,
    document: Document,
    scroll: Scroll<Key>,
    shared: Rc<Shared>,
    /// The rows on the screen.
    views: HashMap<Key, Entity<RowView>>,
    images: images::Queue,
    selection: Option<Selection>,
    /// The same for the rows as they are now.
    selected: Option<Selected>,
    press: Option<PressedMouse>,
    /// Where the mouse is, if it's above the list and nothing covers that.
    mouse: Option<Point<Pixels>>,
    /// The link below the mouse.
    hovered: Option<(Key, Link)>,
    /// The cell of a board below the mouse, and the one where a click has started.
    pointed: Option<Pointed>,
    pressed_cell: Option<Pointed>,
    /// The place of the mouse, once it has rested on the cell for a moment.
    rests: Option<Point<Pixels>>,
    resting: Option<Task<()>>,
    /// What the keyboard has reached.
    current: Option<(Key, Spot)>,
    /// The user is looking at an image above all of this, and then goes on at the same place. See
    /// [`Self::has_come_back`].
    comes_back: bool,
    /// See [`Self::set_scope`].
    scope: Scope,
    /// See [`Self::set_heard`].
    heard: Option<Heard>,
    /// One for each question that waits for an answer.
    guards: HashMap<Key, Guard<Key>>,
    bar: Bar,
    bounds: Bounds<Pixels>,
    /// How wide the rows are.
    width: Pixels,
    /// How many pixels the screen has for one of GPUI's.
    scale: f32,
    /// Where to go as soon as that's loaded, unless the user has gone somewhere else by then: the
    /// second one is [`Scroll::moves`].
    going_to: Option<(Target, usize)>,
    /// What the user has opened last. Until they go somewhere else, which the second one says in the same
    /// way, they also want to see what's still being loaded for that.
    opened: Option<(Key, usize)>,
    /// The row with the button that the user has pressed last, if that also changes what's above it. It stays below the
    /// mouse until they go somewhere else, and the second one says that, too.
    stays: Option<(Key, usize)>,
    /// What was at the top of the view in the last picture, and which share of it was above that.
    /// The second one is [`Self::is_going`].
    last_place: (Option<(Key, f32)>, bool, usize),
    focus: FocusHandle,
    last_look: Option<Instant>,
    pace: Duration,
    has_waited: bool,
    next_look: Option<Task<()>>,
    /// As long as this is there, the rows are older than what the host has sent.
    behind: Option<Behind>,
    /// The user looks for something.
    finding: Option<Box<Finding>>,
    /// They've found it in a search of all conversations, and that has led them here.
    mentioned: Option<Box<Mentioned>>,
    clock: Option<Task<()>>,
    /// The same for the track of a recording, and how often that has to be drawn.
    step: Option<(Duration, Task<()>)>,
    /// Until the buttons of a question count.
    pause: Option<Task<()>>,
    /// The app's keys for the answers.
    answers: Presses,
    /// The questions that the last one of these wasn't about, although they were visible.
    passed_over: Vec<Key>,
    /// The key that opens and presses things.
    enter: Presses,
    /// The key that presses something is still down. Another view can have heard of its end.
    is_down: bool,
    auto_scroll: Option<Task<()>>,
    _theme: Subscription,
    _release: Subscription,
    /// They're there as soon as there's a window.
    window: Option<[Subscription; 2]>,
}

/// Where the view should go.
enum Target {
    Position(Position),
    Mention(Mention),
}

impl Target {
    /// The same for somebody who comes back later.
    fn position(&self) -> Position {
        match self {
            Self::Position(position) => position.clone(),
            Self::Mention(mention) => Position::start_of(&mention.turn),
        }
    }
}

/// The host has sent the chat anew, and maybe not the turn that the user reads.
#[derive(Default)]
struct Behind {
    /// Which older turns it was asked for, and what ends the wait if they never come.
    asked: Option<(String, Task<()>)>,
}

/// Freeing more rows than this takes milliseconds.
const MANY_ROWS: usize = 1_000;

impl Drop for Transcript {
    /// Usually, this is the UI thread. For thousands of turns, it would be busy for more than a
    /// tenth of a second.
    fn drop(&mut self) {
        let document = std::mem::take(&mut self.document);
        let index = self.finding.as_mut().and_then(|it| it.take_index());
        if document.rows().len() > MANY_ROWS {
            memory::free((document, index));
        }
    }
}

/// Something of an extension that the keyboard can reach. Its place in a row can change.
enum Named {
    Entry(Entry),
    Control(String),
}

/// The view shows another place now, so [`Transcript::position`] can be different.
pub struct Scrolled;

impl EventEmitter<Want> for Transcript {}

impl EventEmitter<Scrolled> for Transcript {}

impl Focusable for Transcript {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Transcript {
    /// `document` can be made on another thread, which is a good idea for a long chat. If the
    /// chat has changed in the meantime, that doesn't matter.
    pub fn new(document: Document, source: Source, cx: &mut Context<Self>) -> Self {
        let shared = Shared::new(None, cx);
        let margin = f32::from(shared.palette.space(1.5));
        // Usually, there's enough space for that.
        let width = widest(&shared.palette);
        let id = cx.entity_id();
        let all = Change {
            old: 0..0,
            new: document.rows().len(),
        };
        let mut transcript = Self {
            source,
            document,
            // Every row begins with some space.
            scroll: Scroll::new((0.0, margin), width.into()),
            shared,
            views: HashMap::new(),
            images: images::Queue::default(),
            selection: None,
            selected: None,
            press: None,
            mouse: None,
            hovered: None,
            pointed: None,
            pressed_cell: None,
            rests: None,
            resting: None,
            current: None,
            comes_back: false,
            scope: Scope::default(),
            heard: None,
            guards: HashMap::new(),
            bar: Bar::default(),
            bounds: Bounds::default(),
            width,
            scale: 1.0,
            going_to: None,
            opened: None,
            stays: None,
            last_place: (None, false, 0),
            focus: cx.focus_handle().tab_stop(true),
            last_look: None,
            pace: PACE,
            has_waited: false,
            next_look: None,
            behind: None,
            finding: None,
            mentioned: None,
            clock: None,
            step: None,
            pause: None,
            answers: Presses::default(),
            passed_over: Vec::new(),
            enter: Presses::default(),
            is_down: false,
            auto_scroll: None,
            _theme: cx.observe_global::<Theme>(Self::theme_changed),
            _release: cx.on_release(move |_, cx| cx.default_global::<Album>().forget(id)),
            window: None,
        };
        transcript.apply(&[all], cx);
        transcript.changed(cx);
        transcript
    }

    /// Shows rows that aren't from a chat, such as those of a [`Sheet`](crate::parts::Sheet). It
    /// starts at the top, and never follows what's new. `controls` draws what the user can touch.
    pub fn of_rows(controls: Rc<dyn Controls>, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(Document::default(), Rc::new(|_, _| {}), cx);
        this.shared = Shared::new(Some(controls), cx);
        let palette = &this.shared.palette;
        let margins = (palette.space(0.4).into(), palette.space(1.2).into());
        this.scroll = Scroll::from_start(margins, this.width.into());
        this
    }

    /// Whether it shows something else than a chat.
    fn is_panel(&self) -> bool {
        self.shared.controls.is_some()
    }

    /// Shows these rows from now on. What was visible stays where it is. [`Scrolled`] comes after the
    /// next layout, because only then, it's known what's visible.
    pub fn show(&mut self, rows: Vec<Row>, cx: &mut Context<Self>) {
        self.last_place.2 = usize::MAX;
        let reached = self.current.and_then(|(key, spot)| {
            let reached = self.name_of(key, spot)?;
            Some((key, reached))
        });
        let changes = self.document.show(rows);
        self.apply(&changes, cx);
        // Something else can be at its place now, and a key would press that.
        if let Some((key, reached)) = reached {
            self.current = self.find_named(key, &reached).map(|spot| (key, spot));
        }
    }

    /// The user has gone to this field with the mouse. So the keyboard goes on from there.
    pub fn reached(&mut self, key: Key, control: &str, cx: &mut Context<Self>) {
        let spot = self.find_named(key, &Named::Control(control.to_owned()));
        let reached = spot.map(|spot| (key, spot));
        if self.current != reached {
            self.current = reached;
            cx.notify();
        }
    }

    fn name_of(&self, key: Key, spot: Spot) -> Option<Named> {
        let view = self.view_at(key)?;
        match spot {
            Spot::Entry(entry) => Some(Named::Entry(view.entries.get(entry)?.clone())),
            Spot::Control(control) => {
                let id = view.controls.get(control)?.id()?;
                Some(Named::Control(id.to_owned()))
            }
            _ => None,
        }
    }

    fn find_named(&self, key: Key, name: &Named) -> Option<Spot> {
        let view = self.view_at(key)?;
        match name {
            Named::Entry(entry) => {
                let place = view.entries.iter().position(|it| it == entry)?;
                Some(Spot::Entry(place))
            }
            Named::Control(id) => {
                let is_it = |it: &Part| it.id() == Some(id);
                Some(Spot::Control(view.controls.iter().position(is_it)?))
            }
        }
    }

    /// How high all rows are together. Those that were never visible are only a guess.
    pub fn height(&self) -> Pixels {
        px(self.scroll.total() as f32)
    }

    /// Where a text is on the screen, for tests. It's the middle of its first letter.
    pub fn place_of(&self, text: &str) -> Option<Point<Pixels>> {
        let place = self.shared.texts.find(text)?;
        self.bounds.contains(&place).then_some(place)
    }

    /// How often somebody has moved the view.
    pub fn moves(&self) -> usize {
        self.scroll.moves()
    }

    /// The numbers of the rows that were visible the last time.
    pub fn visible(&self) -> Range<usize> {
        let placed = self.scroll.placed();
        let first = placed.first().map_or(0, |row| row.index);
        first..placed.last().map_or(0, |row| row.index + 1)
    }

    /// Something in this row looks different now, although its content is the same. It may have
    /// another height, too.
    pub fn draw_again(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(index) = self.document.find(key) else {
            return;
        };
        let change = Change {
            old: index..index + 1,
            new: 1,
        };
        self.apply(&[change], cx);
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        let shared = Shared::new(self.shared.controls.clone(), cx);
        if shared.palette == self.shared.palette {
            return;
        }
        self.shared = shared;
        self.views.clear();
        self.scroll.forget_heights();
        // Everything looks different.
        self.guards.clear();
        cx.notify();
    }

    /// The chat may be different now. This never asks `source` at once, so the app can call it
    /// while it changes what that reads.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        if self.next_look.is_some() {
            return;
        }
        let now = cx.background_executor().now();
        let since = self
            .last_look
            .map(|last| now.saturating_duration_since(last));
        match since.map_or(Duration::ZERO, |since| self.pace.saturating_sub(since)) {
            Duration::ZERO => {
                self.next_look = Some(Task::ready(()));
                let this = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.next_look = None;
                        this.look(cx);
                    });
                });
            }
            rest => self.look_after(rest, cx),
        }
    }

    /// Call this instead if the host has sent the chat anew, for example after it was restarted.
    /// Maybe that's only the newest turns, and an older one that the user reads would disappear in
    /// front of their eyes. So the rows stay as they are, and the transcript wants older turns until
    /// that one is there again.
    pub fn opened_again(&mut self, cx: &mut Context<Self>) {
        self.behind = Some(Behind::default());
        self.changed(cx);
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
        let start = cx.background_executor().now();
        let source = self.source.clone();
        let place = self.behind.as_ref().and_then(|_| self.position());
        let (mut changes, mut missing) = (None, None);
        source(cx, &mut |chat| {
            if place.as_ref().is_some_and(|place| !place.is_in(chat)) {
                missing.clone_from(&chat.turns_next_cursor);
            }
            if missing.is_none() && (self.has_waited || !self.document.is_starting_again(chat)) {
                changes = Some(self.document.update(chat));
            }
        });
        if let Some(cursor) = missing {
            self.last_look = Some(start);
            return self.wait_for_older(cursor, cx);
        }
        self.behind = None;
        let Some(changes) = changes else {
            if !self.has_waited {
                self.has_waited = true;
                self.look_after(RESTART, cx);
            }
            return;
        };
        self.has_waited = false;
        self.apply(&changes, cx);
        self.load_for_search(cx);
        self.last_look = Some(start);
        let took = cx
            .background_executor()
            .now()
            .saturating_duration_since(start);
        self.pace = PACE.max(took * SHARE);
    }

    /// The turn that the user reads is before these.
    fn wait_for_older(&mut self, cursor: String, cx: &mut Context<Self>) {
        let behind = self.behind.get_or_insert_default();
        if behind.asked.as_ref().is_some_and(|(it, _)| *it == cursor) {
            return;
        }
        let end = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LONGEST_LOAD).await;
            let _ = this.update(cx, Self::catch_up);
        });
        behind.asked = Some((cursor.clone(), end));
        cx.emit(Want::LoadOlder { cursor });
    }

    /// Shows what the host has sent, wherever the user is. Otherwise, nothing new would ever come.
    fn catch_up(&mut self, cx: &mut Context<Self>) {
        self.behind = None;
        self.changed(cx);
    }

    /// Something has changed in the document.
    fn apply(&mut self, changes: &[Change], cx: &mut Context<Self>) {
        if changes.is_empty() {
            return;
        }
        if let Some((key, moves)) = self.stays
            && moves == self.scroll.moves()
            && self.document.is_beside(key, changes)
        {
            self.hold(key);
        }
        let rows = self.document.rows();
        self.scroll.change(changes, |index| {
            let row = &rows[index];
            Item {
                key: row.key,
                height: estimate(row, self.width, &self.shared.palette),
                is_content: !matches!(&*row.content, Content::Older(_)),
            }
        });
        // Whoever has seen a question hasn't seen what's different in it now.
        for (question, range) in self.document.questions() {
            let Some(guard) = self.guards.get_mut(&question) else {
                continue;
            };
            for change in changes {
                let new = change.old.start..change.old.start + change.new;
                if new.start < range.end && range.start < new.end {
                    let new = new.start.max(range.start)..new.end.min(range.end);
                    guard.change(rows[new].iter().map(|row| row.key));
                }
            }
        }
        self.current = self.current.and_then(|current| self.follow(current));
        self.go_on(cx);
        self.look_through_soon(cx);
        self.go_on_to_hit(cx);
        self.selection_changed(cx);
    }

    fn hold(&mut self, key: Key) {
        self.scroll.hold(key);
        self.stays = Some((key, self.scroll.moves()));
    }

    /// A content has been loaded, see [`Want::Read`].
    pub fn loaded(
        &mut self,
        read: &Read,
        result: Result<ResourceReadResult, String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(order) = self.document.order(Subject::Far(read.clone())) {
            let text = result.and_then(|result| contents::whole_text(&result));
            return match text {
                Ok(json) => Self::make(order, json, cx),
                Err(problem) => self.made(&order, Err(problem), cx),
            };
        }
        let changes = self.document.loaded(read, result);
        self.apply(&changes, cx);
        if let Some((opened, moves)) = self.opened
            && moves == self.scroll.moves()
            && self.document.is_in_open(opened, &changes)
            && self.is_on_screen(opened)
        {
            self.show_opened(opened);
        }
    }

    /// Whether some of this row was visible in the last picture.
    fn is_on_screen(&self, key: Key) -> bool {
        let index = self.document.find(key);
        index.is_some_and(|index| self.scroll.find(index).is_some())
    }

    /// What somebody has opened doesn't stay below the view.
    fn show_opened(&mut self, key: Key) {
        self.opened = self.document.end_of_open(key).map(|last| {
            self.scroll.open(key, last);
            (key, self.scroll.moves())
        });
    }

    /// Which extensions draw blocks of code. `None` if nothing here may come from extensions,
    /// whether that's code or what the user sees of a tool. This can change at any time.
    pub fn set_painters(&mut self, painters: Option<Painters>, cx: &mut Context<Self>) {
        let changes = self.document.set_painters(painters);
        self.apply(&changes, cx);
    }

    /// The tree of parts that an extension has made of a block of code, as JSON, see
    /// [`Want::Draw`]. `None` if it leaves that as it is.
    pub fn drawn(&mut self, order: &Order, tree: Option<String>, cx: &mut Context<Self>) {
        match tree {
            Some(json) => Self::make(order.clone(), json, cx),
            None => self.made(order, Ok(Sheet::default()), cx),
        }
    }

    /// Somebody sees the place for something that an extension draws.
    fn ask_for(order: Order, cx: &mut Context<Self>) {
        match &*order.subject {
            Subject::Code { .. } => cx.emit(Want::Draw(order)),
            Subject::Far(read) => cx.emit(Want::Read(read.clone())),
            Subject::Details(json) => {
                let json = json.clone();
                Self::make(order, json, cx);
            }
        }
    }

    /// Code gets its colours there, for example, and pictures are decoded. So the thread of the
    /// window doesn't do that.
    fn make(order: Order, json: String, cx: &mut Context<Self>) {
        let subject = order.subject.clone();
        let made = cx.background_spawn(async move { drawings::make(&subject, &json) });
        cx.spawn(async move |this, cx| {
            let made = made.await;
            let _ = this.update(cx, |this, cx| this.made(&order, made, cx));
        })
        .detach();
    }

    fn made(&mut self, order: &Order, sheet: Result<Sheet, String>, cx: &mut Context<Self>) {
        let changes = self.document.drawn(order, sheet);
        self.apply(&changes, cx);
    }

    /// Something that the user wanted didn't work, and this is why. If it worked, the chat says
    /// so by itself.
    pub fn failed(&mut self, want: &Want, problem: String, cx: &mut Context<Self>) {
        let changes = match want {
            Want::LoadOlder { cursor } => {
                let asked = self.behind.as_ref().and_then(|it| it.asked.as_ref());
                if asked.is_some_and(|(asked, _)| asked == cursor) {
                    return self.catch_up(cx);
                }
                if self.document.older_cursor() != Some(cursor) {
                    return;
                }
                self.document.older(Older::Failed(problem))
            }
            Want::Read(read) => return self.loaded(read, Err(problem), cx),
            Want::ReadForSearch(read) => return self.read_for_search(read, Err(problem), cx),
            Want::Image(order) => return self.image_loaded(order, Err(problem), cx),
            Want::Draw(order) => return self.made(order, Err(problem), cx),
            Want::Undo(order) => return self.undone(order, Err(problem), cx),
            want => match want.wish() {
                Some((id, wish)) => self.document.sent(id, wish, Some(problem)),
                None => return,
            },
        };
        self.apply(&changes, cx);
    }

    /// What has come of it if somebody wanted to take something back, see [`Want::Undo`]. If the host has done it, the
    /// chat says where the new list is.
    pub fn undone(
        &mut self,
        order: &undo::Order,
        answer: Result<Undid, String>,
        cx: &mut Context<Self>,
    ) {
        // By now, the chat may say where the new list is.
        self.look(cx);
        let changes = self.document.undone(order, answer);
        self.apply(&changes, cx);
        // At the end of the view, there may be no room for what the host says.
        if self.stays == Some((order.key, self.scroll.moves())) {
            self.scroll.reveal(order.key);
            self.stays = Some((order.key, self.scroll.moves()));
        }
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
        self.mentioned = None;
        self.scroll.go_to_end();
        cx.notify();
    }

    /// Where the user is, to go back there after a restart. `None` if the view follows the end.
    /// Asking takes no time worth mentioning, and [`Scrolled`] says when it can be different.
    pub fn position(&self) -> Option<Position> {
        match &self.going_to {
            Some((target, _)) if self.is_going() => Some(target.position()),
            _ => {
                let (row, share) = self.scroll.place()?;
                self.document.position(row, share)
            }
        }
    }

    /// Goes back to where the user was. If that's loaded, nobody sees another place before it, also
    /// right after [`Self::new`]. If it isn't, the transcript wants older turns until it's there or
    /// until there are no more, unless the user goes somewhere else in the meantime.
    pub fn go_to(&mut self, position: Position, cx: &mut Context<Self>) {
        self.go_to_target(Target::Position(position), cx);
    }

    fn go_to_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.mentioned = None;
        // As far as anybody knows, it's above everything that's there.
        self.scroll.go_to(0);
        self.going_to = Some((target, self.scroll.moves()));
        self.go_on(cx);
        cx.notify();
    }

    /// Whether it's on its way to a place that isn't loaded yet.
    fn is_going(&self) -> bool {
        let going = self.going_to.as_ref();
        going.is_some_and(|(_, moves)| *moves == self.scroll.moves())
    }

    /// Goes to the place that wasn't loaded, if it is now.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        let is_going = self.is_going();
        let Some((target, moves)) = self.going_to.take().filter(|_| is_going) else {
            return;
        };
        match &target {
            Target::Position(position) => {
                if let Some((row, share)) = self.document.find_position(position) {
                    return self.scroll.go_to_place(row, share);
                }
            }
            Target::Mention(mention) => {
                if let Some(found) = self.document.find_mention(mention) {
                    return self.show_mention(mention, found, cx);
                }
            }
        }
        if self.document.older_cursor().is_some() || self.document.rows().is_empty() {
            self.going_to = Some((target, moves));
        } else {
            // The chat doesn't have this turn any more.
            self.scroll.go_to_end();
        }
    }

    /// Moves the view. A positive distance shows what's further down.
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        self.scroll.scroll_by(distance.into());
        cx.notify();
    }

    /// The height of a line of text.
    fn line(&self) -> Pixels {
        self.shared.palette.look(Class::Body).line
    }

    /// Stops the agent, if it's working and the user may do that.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        // It may have started since the last look, and that counts more than the user's place.
        self.behind = None;
        self.look(cx);
        let last = self.document.rows().last().map(|row| row.content.clone());
        if let Some(Content::Working(working)) = last.as_deref()
            && !working.is_stopping
            && !working.is_view_only
        {
            let turn = working.turn.clone();
            self.decide(Want::Stop { turn }, cx);
        }
    }

    /// Whether there's a button for that beside what the agent is doing. An app that has one
    /// somewhere else can leave it out.
    pub fn set_shows_stop(&mut self, shows_stop: bool, cx: &mut Context<Self>) {
        let changes = self.document.set_shows_stop(shows_stop);
        self.apply(&changes, cx);
    }

    /// The name of the device where the agent works, if that's another one. Every question says it,
    /// at its start and on the button that allows it, so nobody allows something in the wrong
    /// place. Call this right after [`Self::new`], and whenever the name changes. Then an open
    /// question waits again before its buttons count.
    pub fn set_device(&mut self, name: Option<SharedString>, cx: &mut Context<Self>) {
        let changes = self
            .document
            .set_device(name.as_ref().map(|name| name.as_ref()));
        self.apply(&changes, cx);
    }

    /// Whether the user may only watch. Then nothing here allows or denies a call, stops the agent,
    /// goes on after a failure or signs in, whether with the mouse, with a key or through
    /// [`Self::approve`], [`Self::deny`] and [`Self::stop`]. Everything can still be opened, loaded
    /// and copied. This can change at any time.
    pub fn set_view_only(&mut self, is_view_only: bool, cx: &mut Context<Self>) {
        let changes = self.document.set_view_only(is_view_only);
        self.apply(&changes, cx);
    }

    /// Whether a question also has a button that allows everything from now on. Whoever offers that has to
    /// tell the host about it, see [`Want::ApproveAll`].
    pub fn set_offers_all(&mut self, offers_all: bool, cx: &mut Context<Self>) {
        let changes = self.document.set_offers_all(offers_all);
        self.apply(&changes, cx);
    }

    /// For what that button counts. It says so when the mouse rests on it.
    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = scope;
    }

    pub(crate) fn scope(&self) -> Scope {
        self.scope
    }

    /// Allows what the agent asks for, as a click on the button does, and only if that would
    /// count. If there are several questions in view, it only shows which one it's about, and
    /// counts the next time. This is meant for a key, and holding that down counts once.
    pub fn approve(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.answer(Spot::Approve, window, cx);
    }

    /// The same for the button that allows everything from now on.
    pub fn approve_all(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.answer(Spot::ApproveAll, window, cx);
    }

    /// The same for the one that denies it.
    pub fn deny(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.answer(Spot::Deny, window, cx);
    }

    fn answer(&mut self, spot: Spot, window: &Window, cx: &mut Context<Self>) {
        let is_new = self.answers.is_new(cx.background_executor().now());
        if !is_new || self.document.is_view_only() {
            return;
        }
        // Also those that can't be answered at the moment, because the user could mean them.
        let mut questions = self.document.questions();
        questions.retain(|(_, rows)| rows.clone().any(|row| self.scroll.find(row).is_some()));
        let questions: Vec<Key> = questions.into_iter().map(|(key, _)| key).collect();
        let marked = self.current.filter(|(key, spot)| {
            let is_answer = matches!(spot, Spot::Approve | Spot::ApproveAll | Spot::Deny);
            let is_visible = is_answer || *spot == Spot::Load;
            is_visible && questions.contains(key)
        });
        let chosen = match (marked, &questions[..]) {
            (Some((key, _)), _) => Some(key),
            // If it was there the last time, this may still be about the other one.
            (None, &[key]) if !self.passed_over.contains(&key) => Some(key),
            _ => None,
        };
        let about = chosen.or(questions.first().copied());
        self.passed_over = questions;
        self.passed_over.retain(|key| Some(*key) != about);
        match (chosen, about) {
            // Unlike a click, this could come while something is above it.
            (Some(key), _) if self.shared.were_buttons_covered(key, window) => {}
            (Some(key), _) => self.act(key, spot, cx),
            (None, Some(key)) => self.set_current(Some((key, spot)), cx),
            (None, None) => {}
        }
    }

    /// Opens or presses what the keyboard has reached.
    fn press(&mut self, _: &Press, window: &mut Window, cx: &mut Context<Self>) {
        // In a field, these keys write something.
        let current = self.current.filter(|_| self.focus.is_focused(window));
        let Some((key, spot)) = current else {
            cx.propagate();
            return;
        };
        let is_late = self.enter.is_new(cx.background_executor().now());
        // In a panel, somebody may press a key several times within a moment, for example to count. And
        // whoever has started the wrong recording doesn't wait either.
        let is_quick = self.is_panel() || matches!(spot, Spot::Recording(_));
        let is_new = is_late || is_quick && !self.is_down;
        self.is_down = true;
        if let Spot::Entry(_) | Spot::Control(_) = spot {
            if is_new {
                self.touch(key, spot, window, cx);
            }
            return;
        }
        // Everything else can only happen once, or does no harm.
        let needs_press = matches!(
            spot,
            Spot::Link(_) | Spot::SignIn | Spot::Recording(_) | Spot::Undo
        );
        if is_new || !needs_press {
            self.act(key, spot, cx);
        }
    }

    /// The user has clicked on something in a row.
    fn click(&mut self, key: Key, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        // It may have been the end of a selection.
        if self.press.as_ref().is_some_and(|press| press.is_selecting) {
            return;
        }
        // Whoever clicks on a cell means that, and not the row of a list that it's in.
        if self.pressed_cell.is_some() && matches!(spot, Spot::Entry(_)) {
            return;
        }
        match spot {
            Spot::Entry(_) | Spot::Control(_) => self.touch(key, spot, window, cx),
            _ => self.act(key, spot, cx),
        }
    }

    /// The user wants something from a row of a panel. Whoever has the panel takes care of it.
    fn touch(&self, key: Key, spot: Spot, window: &Window, cx: &mut Context<Self>) {
        let (Some(controls), Some(view)) = (self.shared.controls.clone(), self.view_at(key)) else {
            return;
        };
        match spot {
            Spot::Entry(entry) => {
                if let Some(entry) = view.entries.get(entry).cloned() {
                    window.defer(cx, move |window, cx| controls.choose(&entry, window, cx));
                }
            }
            Spot::Control(control) => {
                if let Some(control) = view.controls.get(control).cloned() {
                    window.defer(cx, move |window, cx| controls.press(&control, window, cx));
                }
            }
            _ => {}
        }
    }

    fn view_at(&self, key: Key) -> Option<&View> {
        match &*self.document.rows()[self.document.find(key)?].content {
            Content::View(view) => Some(view),
            _ => None,
        }
    }

    /// Does what a spot is for, if it's still there.
    fn act(&mut self, key: Key, spot: Spot, cx: &mut Context<Self>) {
        let Some(index) = self.document.find(key) else {
            return;
        };
        let content = self.document.rows()[index].content.clone();
        if !spot::has(&content, spot) {
            return;
        }
        match (spot, &*content) {
            (Spot::Toggle, _) => {
                let key = Document::opener(key);
                let index = self.document.find(key).unwrap_or(index);
                let held = self.document.held_by(index);
                self.scroll.hold(self.document.rows()[held].key);
                let changes = self.document.toggle(key);
                self.apply(&changes, cx);
                self.show_opened(key);
            }
            (Spot::Link(at), content) => {
                if let Some(link) = link_at(content, at) {
                    cx.emit(Want::Open(link.target.clone()));
                }
            }
            (Spot::Approve | Spot::ApproveAll | Spot::Deny, Content::Choice(choice)) => {
                if self.ready(key, cx) != Ready::Now {
                    return;
                }
                let (turn, call) = (choice.turn.clone(), choice.call.clone());
                let want = match spot {
                    Spot::Approve => Want::Approve { turn, call },
                    Spot::ApproveAll => Want::ApproveAll { turn, call },
                    _ => Want::Deny { turn, call },
                };
                self.decide(want, cx);
            }
            (Spot::Load, _) => {
                let changes = self.document.try_again(key);
                self.apply(&changes, cx);
            }
            (Spot::Resume, Content::Failure(failure)) => {
                let turn = failure.turn.clone();
                self.decide(Want::Resume { turn }, cx);
            }
            (Spot::Undo | Spot::UndoAnyway, _) => {
                let is_sure = spot == Spot::UndoAnyway;
                // What's above it says something else then, and may need another line for that.
                self.hold(key);
                let (order, changes) = self.document.undo(key, is_sure);
                self.apply(&changes, cx);
                if let Some(order) = order {
                    cx.emit(Want::Undo(order));
                }
            }
            (Spot::Leave, _) => {
                let changes = self.document.leave(key);
                self.apply(&changes, cx);
            }
            (Spot::Stop, _) => self.stop(cx),
            (Spot::SignIn, _) => cx.emit(Want::SignIn),
            (Spot::Image(at), _) => {
                if let Some(look) = self.document.look_at(index, at) {
                    self.comes_back = true;
                    cx.emit(Want::Look(look));
                }
            }
            (Spot::Recording(_), _) => self.play_or_pause(key, spot, cx),
            (Spot::LoadOlder, _) => self.load_older(cx),
            (Spot::Approve | Spot::ApproveAll | Spot::Deny | Spot::Resume, _) => {}
            // They need the window, see `touch`.
            (Spot::Entry(_) | Spot::Control(_), _) => {}
        }
    }

    fn decide(&mut self, want: Want, cx: &mut Context<Self>) {
        if let Some((id, wish)) = want.wish() {
            let changes = self.document.sent(id, wish, None);
            self.apply(&changes, cx);
        }
        cx.emit(want);
    }

    /// As long as the rows are older than what the host has sent, their cursor isn't good any more.
    fn wants_older(&self) -> bool {
        self.behind.is_none() && self.document.wants_older().is_some()
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let cursor = self.document.older_cursor();
        let Some(cursor) = cursor.filter(|_| self.behind.is_none()) else {
            return;
        };
        let cursor = cursor.to_owned();
        let changes = self.document.older(Older::Loading);
        self.apply(&changes, cx);
        cx.emit(Want::LoadOlder { cursor });
    }
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.window.is_none() {
            let blur = cx.on_blur(&self.focus.clone(), window, |_, window, cx| {
                // This happens at the end of a picture, so what changes now wouldn't be drawn.
                cx.defer_in(window, |this, window, cx| {
                    // Whoever comes back to the window goes on at the same place, and so does
                    // whoever writes something in a field.
                    let is_inside = this.focus.contains_focused(window, cx);
                    if window.is_window_active() && !is_inside && !this.comes_back {
                        this.set_current(None, cx);
                    }
                });
            });
            let activation = cx.observe_window_activation(window, |this, _, cx| {
                this.look_away();
                cx.notify();
            });
            self.window = Some([blur, activation]);
        }
        let controls = self.shared.controls.as_ref();
        let has_keys = controls.is_some_and(|controls| controls.hears_keys(cx));
        div()
            .id("transcript")
            .key_context(if has_keys { WITH_KEYS } else { CONTEXT })
            .on_key_down(cx.listener(Self::key_down))
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(cx.theme().background)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::leave))
            .on_action(cx.listener(|this, _: &LineUp, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|this, _: &LineDown, window, cx| this.step(true, window, cx)))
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
            .on_action(cx.listener(Self::press))
            .on_action(cx.listener(|this, _: &Earlier, _, cx| this.jump(false, cx)))
            .on_action(cx.listener(|this, _: &Later, _, cx| this.jump(true, cx)))
            .on_key_up(cx.listener(|this, _, _, _| this.is_down = false))
            .child(List::new(cx.entity()))
            .children(self.title(cx))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(14.0))
                    .child(Scrollbar::vertical(&self.bar)),
            )
            .context_menu({
                let transcript = cx.weak_entity();
                move |menu, _, cx| match transcript.upgrade() {
                    Some(transcript) => transcript.read(cx).menu(menu),
                    None => menu,
                }
            })
            // Whoever clicks somewhere else only wants to close it.
            .occlude(true)
    }
}
