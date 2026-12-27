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
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use ahp_types::{commands::ResourceReadResult, state::ChatState};
use gpui_kit::{
    component::{ActiveTheme, Theme, menu::ContextMenuExt, scroll::Scrollbar},
    prelude::*,
    *,
};

use crate::{
    contents::Read,
    document::{Change, Content, Document, Key, Models, Older},
    guard::{Guard, Ready},
    link::Link,
    scroll::{Item, Scroll},
    select::{Selected, Selection},
    spot::{Spot, spots},
    want::Want,
};

mod bar;
mod icon;
mod keys;
mod layout;
mod list;
mod mouse;
mod palette;
mod passage;
mod row;
#[cfg(test)]
mod tests;

use bar::Bar;
use layout::{estimate, widest};
use list::List;
use mouse::{PressedMouse, link_at};
use palette::Class;
use row::{RowView, Shared};

/// How often the transcript looks at the chat while it changes. Text that comes in faster would
/// only cost time.
const PACE: Duration = Duration::from_millis(16);

/// When a reply broke off, everything that's still true comes again, part by part. This is how
/// long that may take before it's shown.
const RESTART: Duration = Duration::from_millis(60);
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
    /// Where the mouse is, if it's above the list and nothing covers that.
    mouse: Option<Point<Pixels>>,
    /// The link below the mouse.
    hovered: Option<(Key, Link)>,
    /// What the keyboard has reached.
    current: Option<(Key, Spot)>,
    /// One for each question that waits for an answer.
    guards: HashMap<Key, Guard<Key>>,
    bar: Bar,
    bounds: Bounds<Pixels>,
    /// How wide the rows are.
    width: Pixels,
    focus: FocusHandle,
    last_look: Option<Instant>,
    has_waited: bool,
    next_look: Option<Task<()>>,
    clock: Option<Task<()>>,
    /// Until the buttons of a question count.
    pause: Option<Task<()>>,
    auto_scroll: Option<Task<()>>,
    _theme: Subscription,
    /// They're there as soon as there's a window.
    window: Option<[Subscription; 2]>,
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
        let shared = Shared::new(cx);
        let margin = f32::from(shared.palette.space(1.5));
        // Usually, there's enough space for that.
        let width = widest(&shared.palette);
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
            selection: None,
            selected: None,
            press: None,
            mouse: None,
            hovered: None,
            current: None,
            guards: HashMap::new(),
            bar: Bar::default(),
            bounds: Bounds::default(),
            width,
            focus: cx.focus_handle().tab_stop(true),
            last_look: None,
            has_waited: false,
            next_look: None,
            clock: None,
            pause: None,
            auto_scroll: None,
            _theme: cx.observe_global::<Theme>(Self::theme_changed),
            window: None,
        };
        transcript.apply(&[all], cx);
        transcript.look(cx);
        transcript
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    fn theme_changed(&mut self, cx: &mut Context<Self>) {
        let shared = Shared::new(cx);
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
        self.scroll.change(changes, |index| {
            let row = &rows[index];
            Item {
                key: row.key,
                height: estimate(row, self.width, &self.shared.palette),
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
        self.current = self.current.and_then(|current| self.follow(current));
        self.selection_changed(cx);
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
            Want::LoadOlder { cursor } => {
                if self.document.older_cursor() != Some(cursor) {
                    return;
                }
                self.document.older(Older::Failed(problem))
            }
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

    /// Moves the view. A positive distance shows what's further down.
    pub fn scroll_by(&mut self, distance: Pixels, cx: &mut Context<Self>) {
        self.scroll.scroll_by(distance.into());
        cx.notify();
    }

    /// The height of a line of text.
    fn line(&self) -> Pixels {
        self.shared.palette.look(Class::Body).line
    }

    /// Stops the agent, if it's working.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.document.rows().last() {
            self.act(row.key, Spot::Stop, cx);
        }
    }

    /// The user has clicked on something in a row.
    fn click(&mut self, key: Key, spot: Spot, cx: &mut Context<Self>) {
        // It may have been the end of a selection.
        if !self.press.as_ref().is_some_and(|press| press.is_selecting) {
            self.act(key, spot, cx);
        }
    }

    /// Does what a spot is for, if it's still there.
    fn act(&mut self, key: Key, spot: Spot, cx: &mut Context<Self>) {
        let Some(index) = self.document.find(key) else {
            return;
        };
        let content = self.document.rows()[index].content.clone();
        if !spots(&content).contains(&spot) {
            return;
        }
        match (spot, &*content) {
            (Spot::Toggle, _) => {
                self.scroll.hold(self.document.held_by(index));
                let changes = self.document.toggle(key);
                self.apply(&changes, cx);
            }
            (Spot::Link(at), content) => {
                if let Some(link) = link_at(content, at) {
                    cx.emit(Want::Open(link.target.clone()));
                }
            }
            (Spot::Approve | Spot::Deny, Content::Choice(choice)) => {
                if self.ready(key, cx) != Ready::Now {
                    return;
                }
                let (turn, call) = (choice.turn.clone(), choice.call.clone());
                let want = match spot {
                    Spot::Approve => Want::Approve { turn, call },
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
            (Spot::Stop, Content::Working(working)) => {
                let turn = working.turn.clone();
                self.decide(Want::Stop { turn }, cx);
            }
            (Spot::SignIn, _) => cx.emit(Want::SignIn),
            (Spot::LoadOlder, _) => self.load_older(cx),
            (Spot::Approve | Spot::Deny | Spot::Resume | Spot::Stop, _) => {}
        }
    }

    fn decide(&mut self, want: Want, cx: &mut Context<Self>) {
        if let Some((id, wish)) = want.wish() {
            let changes = self.document.sent(id, wish, None);
            self.apply(&changes, cx);
        }
        cx.emit(want);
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
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.window.is_none() {
            let blur = cx.on_blur(&self.focus.clone(), window, |_, window, cx| {
                // This happens at the end of a picture, so what changes now wouldn't be drawn.
                cx.defer_in(window, |this, window, cx| {
                    // Whoever comes back to the window goes on at the same place.
                    if window.is_window_active() {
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
            .context_menu({
                let transcript = cx.weak_entity();
                move |menu, _, cx| match transcript.upgrade() {
                    Some(transcript) => transcript.read(cx).menu(menu),
                    None => menu,
                }
            })
    }
}
