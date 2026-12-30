//! The editor on the screen.
//!
//! What it does is in [`Field`]. This passes on keys, the mouse and the clipboard, and draws.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use gpui_kit::{
    App, Bounds, Context, DragMoveEvent, EventEmitter, ExternalPaths, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Point, Render, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    accesskit::Role,
    component::{ActiveTheme as _, menu::ContextMenuExt as _, scroll::Scrollbar},
    div,
    prelude::FluentBuilder as _,
};
use sepulkit_core::id::PromptId;

use crate::{
    content::{Draft, File, Prompt},
    device::Device,
    field::{Event, Field},
    suggest::Suggestion,
};

mod chips;
mod clipboard;
mod fonts;
mod icons;
mod input;
mod keys;
mod list;
#[cfg(not(windows))]
mod others;
mod paint;
mod previews;
mod scroll;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use clipboard::{Clipboard, Private};
pub use clipboard::{IN_USE, copy_image};
use fonts::{Fonts, Typeface};
use keys::{Copy, Cut, Paste, PastePlain, Run};
use paint::Surface;
use previews::{Arrived, Previews};
use scroll::ScrollBar;

#[cfg(not(windows))]
use others as system;
#[cfg(windows)]
use windows as system;

/// The editor has room for this many rows, also if it's empty. That way, most prompts don't move
/// what's above it.
const FEWEST_ROWS: usize = 3;
/// How much of the window's height it takes at most.
const LARGEST_SHARE: f32 = 0.4;

/// Lists that come quickly shouldn't flicker.
const PATIENCE: Duration = Duration::from_millis(200);

/// After this time without the focus, the user may not remember what's in the editor. No menu is
/// open for that long.
const LONG_AGO: Duration = Duration::from_secs(30);

const LEAVING: &str = "Your prompt is sent as soon as its image is ready.";

/// Call this once, when the app starts, after gpui-kit's own `init`.
pub fn init(cx: &mut App) {
    keys::bind(cx);
    system::listen(cx);
    Clipboard::install(system::Shared, cx);
}

/// The same for tests. Copy and paste only work within the process, so that they never touch the
/// clipboard of whoever is using the computer.
pub fn init_for_tests(cx: &mut App) {
    keys::bind(cx);
    Clipboard::install(Private::default(), cx);
}

/// The prompt editor. Make one for each session, and see the [crate's description](crate).
///
/// ```no_run
/// use gpui_kit::{AppContext as _, Context, Entity, Window};
/// use sepulkit_editor::{Draft, Editor, Event, Outgoing, Query};
///
/// struct Session {
///     editor: Entity<Editor>,
/// }
///
/// impl Session {
///     fn new(draft: Draft, window: &mut Window, cx: &mut Context<Self>) -> Self {
///         let editor = cx.new(|cx| Editor::new(window, cx));
///         cx.subscribe(&editor, Self::heard).detach();
///         editor.update(cx, |editor, cx| {
///             editor.set_placeholder("What should the agent do?", cx);
///             editor.restore(draft, cx);
///         });
///         Self { editor }
///     }
///
///     fn heard(&mut self, editor: Entity<Editor>, event: &Event, cx: &mut Context<Self>) {
///         match event {
///             Event::Changed => self.save_soon(cx),
///             Event::Query(query) => self.look_for(query, cx),
///             Event::Send(outgoing) => self.save_and_send(editor.read(cx).draft(), outgoing, cx),
///             Event::Kept(_) | Event::Refused => {}
///         }
///     }
///     # fn save_soon(&self, _: &mut Context<Self>) {}
///     # fn look_for(&self, _: &Query, _: &mut Context<Self>) {}
///     # fn save_and_send(&self, _: Draft, _: &Outgoing, _: &mut Context<Self>) {}
/// }
/// ```
///
/// Later, `look_for` gives what it finds to [`Editor::answer`], and `save_and_send` calls
/// [`Editor::arrived`] or [`Editor::failed`].
pub struct Editor {
    field: Field<Fonts>,
    focus: FocusHandle,
    is_focused: bool,
    placeholder: SharedString,
    /// Where the text was in the last frame, without the space around it.
    view: Option<Bounds<Pixels>>,
    is_cursor_on: bool,
    blinking: Task<()>,
    /// A key that has done something and wasn't released yet, and when it was last heard of. Windows
    /// repeats keys that are held.
    held: Option<(&'static str, Instant)>,
    /// When the editor has lost the focus.
    left: Option<Instant>,
    is_dragging: bool,
    /// Goes on scrolling while the mouse is outside of the view.
    dragging: Task<()>,
    /// Files that the user holds over the editor, and where.
    dropping: Option<(ExternalPaths, Point<Pixels>)>,
    device: Device,
    improving: Task<()>,
    /// Whether the app takes long to find something.
    waits_long: bool,
    waiting: Task<()>,
    /// Tells the user that a sent prompt waits for its image.
    leaving: Option<Task<()>>,
    list: list::Scroll,
    scroll_bar: ScrollBar,
    previews: Previews,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Event> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// For the app.
impl Editor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let fonts = Fonts::new(window.text_system().clone(), Typeface::of(cx.theme()));
        let announcer = previews::announcer(cx);
        // GPUI also calls the first two when the whole window gets the focus or loses it.
        let subscriptions = [
            cx.on_focus(&focus, window, |this, _, cx| {
                this.is_focused = true;
                // It was for something else, such as a menu or a list of sessions.
                this.held = system::held_key().map(|key| (key, Instant::now()));
                let is_new = this.left.is_none_or(|left| left.elapsed() > LONG_AGO);
                if this.held.is_some() && is_new {
                    this.field.come_up();
                }
                this.blink(cx);
                cx.notify();
            }),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.is_focused = false;
                this.held = None;
                this.left = Some(Instant::now());
                this.blinking = Task::ready(());
                this.end_composition(cx);
                this.follow_up(cx);
            }),
            cx.subscribe(&announcer, |this, _, Arrived(picture), cx| {
                this.picture_arrived(picture, cx);
            }),
        ];
        Self {
            field: Field::new(fonts),
            is_focused: false,
            focus,
            placeholder: SharedString::default(),
            view: None,
            is_cursor_on: true,
            blinking: Task::ready(()),
            held: None,
            left: None,
            is_dragging: false,
            dragging: Task::ready(()),
            dropping: None,
            device: Device::new(),
            improving: Task::ready(()),
            waits_long: false,
            waiting: Task::ready(()),
            leaving: None,
            list: list::Scroll::default(),
            scroll_bar: ScrollBar::default(),
            previews: Previews::default(),
            _subscriptions: subscriptions,
        }
    }

    /// What an empty editor says.
    pub fn set_placeholder(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = text.into();
        cx.notify();
    }

    /// Whether Enter sends and Shift+Enter starts a new line, which is how it starts, or the other
    /// way round. Ctrl+Enter always sends.
    pub fn set_enter_sends(&mut self, enter_sends: bool) {
        self.field.set_enter_sends(enter_sends);
    }

    /// Whether the agent is on another device than the user. From then on, the editor [marks the
    /// files](File::is_here) that the user drops, pastes or adds. Those from suggestions are where the
    /// agent is, so they stay as they are.
    ///
    /// This doesn't change what's already in the prompt, so call it right after [`Self::new`]. For
    /// later, there's [`Self::move_to`].
    pub fn set_is_elsewhere(&mut self, is_elsewhere: bool) {
        self.device.is_elsewhere = is_elsewhere;
    }

    /// The user has chosen another device for the agent. Only call this if it really is another one.
    /// The saved draft has to be [back](Self::restore) before, and no prompt may be on its way to the
    /// host. One that has [failed](Self::failed) isn't any more.
    ///
    /// Files of the user's device [get the mark](File::is_here) or lose it. What only the device from
    /// before knows becomes text: its own files, and mentions of its sessions. Neither undo nor an
    /// earlier prompt brings them back.
    ///
    /// The app then gets [`Event::Changed`], and a new [`Event::Query`] if a list is open. What it has
    /// given to [`Self::set_commands`] stays until it gives something else.
    pub fn move_to(&mut self, is_elsewhere: bool, cx: &mut Context<Self>) {
        self.end_composition(cx);
        let from = self.device;
        self.device = from.next(is_elsewhere);
        self.field.move_to(from, self.device);
        self.follow_up(cx);
    }

    /// Say here why nothing can be sent at the moment, or `None` if it can. The user sees it when
    /// they try, and the prompt stays.
    pub fn set_obstacle(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        self.field.set_obstacle(reason);
        cx.notify();
    }

    /// Prompts that the user can bring back with the up arrow, from old to new. The editor adds
    /// what's sent from here.
    pub fn set_earlier(&mut self, prompts: Vec<Prompt>) {
        self.field.set_earlier(prompts);
    }

    /// Commands that the editor should recognise from the start, each with its `/`. It also learns
    /// them from the suggestions.
    pub fn set_commands(&mut self, commands: Vec<String>, cx: &mut Context<Self>) {
        self.field.set_commands(commands);
        cx.notify();
    }

    /// Shows what the app has found for an [`Event::Query`], the best first. The app can do that
    /// several times, each time with everything it has found so far. `is_last` says that there will
    /// be no more. Answers to old queries are ignored.
    pub fn answer(
        &mut self,
        query: u64,
        suggestions: Vec<Suggestion>,
        is_last: bool,
        cx: &mut Context<Self>,
    ) {
        self.field.answer(query, suggestions, is_last);
        self.follow_up(cx);
    }

    /// What the list that's open offers. Empty if there's none.
    pub fn suggested(&self) -> &[Suggestion] {
        let list = self.field.suggestions().list();
        list.map_or(&[], |list| list.items())
    }

    /// Does the same as Ctrl+Enter, for a button.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        self.end_composition(cx);
        self.field.send();
        self.follow_up(cx);
    }

    /// Whether the user has sent a prompt that still waits for its image. Its [`Event::Send`] comes
    /// later.
    pub fn is_leaving(&self) -> bool {
        self.field.is_leaving()
    }

    /// Whether something is on its way that [`Self::draft`] doesn't have yet, such as an image that
    /// the user has just pasted. It takes a moment, and nothing is lost if the app waits for that.
    pub fn is_busy(&self) -> bool {
        self.field.is_busy()
    }

    /// The host has the prompt with this ID, so the draft doesn't have to keep it any more.
    pub fn arrived(&mut self, id: PromptId, cx: &mut Context<Self>) {
        self.field.arrived(id);
        self.follow_up(cx);
    }

    /// The host doesn't have the prompt with this ID and won't get it. It comes back above what the
    /// user has typed since, and the user sees the reason.
    ///
    /// If it isn't certain that the host doesn't have it, send it again instead. Otherwise the user
    /// may send it a second time, and then it has another ID.
    pub fn failed(&mut self, id: PromptId, reason: impl Into<String>, cx: &mut Context<Self>) {
        self.field.failed(id, reason.into());
        self.follow_up(cx);
    }

    /// The same if somebody else tells the user why.
    pub fn put_back(&mut self, id: PromptId, cx: &mut Context<Self>) {
        self.field.put_back(id);
        self.follow_up(cx);
    }

    /// Puts a waiting prompt into the editor, so that the user can change it. The draft stays as it
    /// is and comes back afterwards. `key` is whatever the app calls it.
    ///
    /// The changed prompt comes with an [`Event::Send`]. If the user leaves without sending, there's an
    /// [`Event::Kept`], and what was changed is still there the next time.
    pub fn change(&mut self, key: impl Into<String>, prompt: Prompt, cx: &mut Context<Self>) {
        self.end_composition(cx);
        self.field.change(key.into(), prompt);
        self.follow_up(cx);
    }

    /// The key of the waiting prompt that the user is changing.
    pub fn changing(&self) -> Option<&str> {
        self.field.changing()
    }

    /// Does the same as Escape, for a button: it goes back to the draft, and the waiting prompt
    /// stays as it was.
    pub fn stop_changing(&mut self, cx: &mut Context<Self>) {
        self.end_composition(cx);
        self.field.stop_changing();
        self.follow_up(cx);
    }

    /// The keys of all prompts that are waiting now. Call this as soon as the app knows them, and
    /// again whenever one comes or goes. It costs nothing if they are still the same.
    ///
    /// The agent can get a prompt while the user is changing it. Then the user goes on with a new
    /// prompt. Changes of a prompt that the user has left before go to the draft.
    pub fn set_waiting(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        if self.field.set_waiting(keys) {
            self.follow_up(cx);
        }
    }

    /// Everything that would be lost if the app ended now.
    ///
    /// This takes a millisecond or two for each megabyte of text, so call it to save the draft, and
    /// not for each [`Event::Changed`].
    pub fn draft(&self) -> Draft {
        self.field.draft()
    }

    /// Brings a draft back. If the user has already typed something, that stays below it.
    ///
    /// What was on its way to the host comes again as an [`Event::Send`], so listen to those first.
    pub fn restore(&mut self, draft: Draft, cx: &mut Context<Self>) {
        self.field.restore(draft);
        self.follow_up(cx);
    }

    /// Puts files of the user's device into the prompt where the cursor is. Images become images.
    pub fn add_files(&mut self, files: Vec<File>, cx: &mut Context<Self>) {
        let chips = files.into_iter().map(|file| self.chip_for(file, cx));
        let chips = chips.collect();
        self.field.insert_chips(chips);
        self.follow_up(cx);
    }

    /// Whether the user holds files over the text. The editor takes them where they're dropped, so
    /// whatever is around it shouldn't.
    pub fn is_dropping(&self) -> bool {
        self.dropping.is_some()
    }

    /// Whether there's nothing to send.
    pub fn is_empty(&self) -> bool {
        self.field.is_blank()
    }
}

/// What the user does.
impl Editor {
    /// Tells the app and the screen about what has just happened.
    fn follow_up(&mut self, cx: &mut Context<Self>) {
        for event in self.field.take_events() {
            match &event {
                Event::Query(_) => self.wait_for_list(cx),
                Event::Changed => self.improve_later(cx),
                _ => {}
            }
            cx.emit(event);
        }
        if !self.field.is_leaving() {
            if self.leaving.take().is_some() && self.field.notice() == Some(LEAVING) {
                self.field.clear_notice();
            }
        } else if self.leaving.is_none() {
            self.leaving = Some(cx.spawn(async move |this, cx| {
                let patience = clipboard::PATIENCE;
                cx.background_executor().timer(patience).await;
                let _ = this.update(cx, |this, cx| {
                    this.field.notify(LEAVING);
                    cx.notify();
                });
            }));
        }
        self.blink(cx);
        cx.notify();
    }

    /// Keeps the preview of an input method as it is, and tells the input method.
    fn end_composition(&mut self, cx: &mut Context<Self>) {
        if self.field.finish_composition() {
            // It answers at once, but GPUI can't listen before this is done.
            cx.spawn(async move |_, _| system::cancel_composition())
                .detach();
        }
    }

    fn run(&mut self, Run(command): &Run, _: &mut Window, cx: &mut Context<Self>) {
        self.end_composition(cx);
        let key = command.key_to_release();
        let held = self.held.take();
        // If nobody has told us that the key was released, it isn't stuck for long.
        let is_held = held.is_some_and(|(held, last)| {
            key == Some(held) && last.elapsed() < system::FIRST_REPETITION
        });
        let is_done = if is_held {
            self.field.repeat(*command)
        } else {
            self.field.run(*command)
        };
        if is_done {
            self.held = key.map(|key| (key, Instant::now()));
        } else {
            cx.propagate();
        }
        self.follow_up(cx);
    }

    fn key_up(&mut self, event: &KeyUpEvent) {
        self.held.take_if(|(key, _)| *key == event.keystroke.key);
    }

    /// Where a point of the window is: how far from the left edge of the text, and how many rows
    /// below the upper edge of the view.
    fn point(&self, position: Point<Pixels>) -> Option<(f32, f32)> {
        let from = position - self.view?.origin;
        let row_height = self.field.shaper().row_height();
        Some((from.x.into(), from.y / row_height))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((x, y)) = self.point(event.position) else {
            return;
        };
        match event.button {
            MouseButton::Left => {
                self.end_composition(cx);
                let character = self.field.hit(x, y).character;
                let is_unfolded = event.click_count == 2
                    && character.is_some_and(|character| self.field.unfold(character.range.start));
                if !is_unfolded {
                    let is_extending = event.modifiers.shift;
                    self.field.press(x, y, event.click_count, is_extending);
                    self.is_dragging = true;
                }
            }
            MouseButton::Right => self.field.press_for_menu(x, y),
            _ => return,
        }
        self.follow_up(cx);
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.dragging() {
            self.drag_to(event.position, cx);
        } else {
            // The button was released where nobody has told us.
            self.stop_dragging(cx);
        }
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((x, y)) = self.point(position) else {
            return;
        };
        self.dragging = Task::ready(());
        if self.field.drag(x, y) {
            self.dragging = cx.spawn(async move |this, cx| {
                loop {
                    let frame = Duration::from_millis(16);
                    cx.background_executor().timer(frame).await;
                    let goes_on = this.update(cx, |this, cx| {
                        let goes_on = this.field.drag(x, y);
                        this.follow_up(cx);
                        goes_on
                    });
                    if !goes_on.unwrap_or(false) {
                        return;
                    }
                }
            });
        }
        self.follow_up(cx);
    }

    fn stop_dragging(&mut self, cx: &mut Context<Self>) {
        self.field.release();
        self.is_dragging = false;
        self.dragging = Task::ready(());
        self.follow_up(cx);
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let row_height = self.field.shaper().row_height();
        let rows = -(event.delta.pixel_delta(row_height).y / row_height);
        let before = self.field.extent().0;
        self.field.scroll(rows);
        self.update_extent();
        if (self.field.extent().0 - before).abs() > 0.001 {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Starts to blink again, so that the cursor is always visible while it moves.
    fn blink(&mut self, cx: &mut Context<Self>) {
        self.is_cursor_on = true;
        let policy = cx.theme().cursor_blink;
        let Some(interval) = policy.interval().filter(|_| self.is_focused) else {
            self.blinking = Task::ready(());
            return;
        };
        let started = Instant::now();
        self.blinking = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                let is_over = policy
                    .idle_timeout()
                    .is_some_and(|timeout| started.elapsed() >= timeout);
                let updated = this.update(cx, |this, cx| {
                    this.is_cursor_on = is_over || !this.is_cursor_on;
                    cx.notify();
                });
                if is_over || updated.is_err() {
                    return;
                }
            }
        });
    }

    fn wait_for_list(&mut self, cx: &mut Context<Self>) {
        self.waits_long = false;
        self.waiting = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                this.waits_long = true;
                cx.notify();
            });
        });
    }

    /// Finds out in spare time how many rows there really are. That only matters to the scroll bar.
    fn improve_later(&mut self, cx: &mut Context<Self>) {
        self.improving = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let has_more = this.update(cx, |this, cx| {
                    let start = Instant::now();
                    let has_time = || start.elapsed() < Duration::from_millis(3);
                    let has_more = this.field.improve(has_time);
                    if !has_more {
                        cx.notify();
                    }
                    has_more
                });
                if !has_more.unwrap_or(false) {
                    return;
                }
            }
        });
    }

    fn follow_theme(&mut self, window: &Window, cx: &App) {
        let typeface = Typeface::of(cx.theme());
        if typeface != *self.field.shaper().typeface() {
            let fonts = Fonts::new(window.text_system().clone(), typeface);
            self.field.set_shaper(fonts);
        }
    }
}

fn file(path: &Path) -> File {
    let name = path.file_name().unwrap_or(path.as_os_str());
    File {
        path: path.to_string_lossy().into_owned(),
        label: name.to_string_lossy().into_owned(),
        is_here: false,
    }
}

/// Files that are dropped.
impl Editor {
    fn files_moved(&mut self, event: &DragMoveEvent<ExternalPaths>, cx: &mut Context<Self>) {
        let place = event.event.position;
        let is_here = self.view.is_some_and(|view| view.contains(&place));
        self.dropping = is_here.then(|| (event.drag(cx).clone(), place));
        cx.notify();
    }

    /// GPUI's own `on_drop` ignores files if the last thing that the user did was typing. If
    /// something else is in front of the text, the files aren't meant for it.
    fn drop_files(&mut self, is_in_front: bool, cx: &mut Context<Self>) {
        cx.notify();
        let dropped = self.dropping.take().filter(|_| is_in_front);
        let Some((paths, place)) = dropped else {
            return;
        };
        let Some((x, y)) = self.point(place) else {
            return;
        };
        self.end_composition(cx);
        self.field.press(x, y, 1, false);
        self.field.release();
        let files = paths.paths().iter().map(|path| file(path));
        self.add_files(files.collect(), cx);
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_theme(window, cx);
        let theme = cx.theme();
        let small = theme.font_size * 0.8125;
        let quiet = theme.muted_foreground;
        // Without it, the user would wonder where the draft is.
        let title = self.field.is_away().then(|| {
            let (title, hint) = match self.changing() {
                Some(_) => ("Changing a waiting prompt", "Esc keeps it as it was"),
                None => ("New prompt", "Esc puts it into your draft"),
            };
            div()
                .flex()
                .justify_between()
                .px(paint::MARGIN_X)
                .pt(paint::MARGIN_Y)
                .text_size(small)
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_color(quiet).child(hint))
        });
        let notice = self.field.notice().map(|notice| {
            let mark = div().size(small * 0.5).rounded(small).bg(theme.warning);
            let line = small * 1.5;
            let notice = SharedString::from(notice.to_owned());
            div()
                .flex()
                .gap_2()
                .px(paint::MARGIN_X)
                .pb(paint::MARGIN_Y)
                .text_size(small)
                .line_height(line)
                // It stays next to the first line.
                .child(div().flex_none().h(line).flex().items_center().child(mark))
                .child(div().flex_1().min_w_0().child(notice))
        });
        let text = window
            .is_a11y_active()
            .then(|| SharedString::from(self.field.document().text().as_str().to_owned()));

        div()
            .id("prompt-editor")
            .key_context(keys::CONTEXT)
            .track_focus(&self.focus)
            .role(Role::MultilineTextInput)
            .aria_label("Prompt")
            .aria_placeholder(self.placeholder.clone())
            .when_some(text, |this, text| this.aria_value(text))
            .on_action(cx.listener(Self::run))
            .on_key_up(cx.listener(|this, event, _, _| this.key_up(event)))
            .on_action(cx.listener(|this, _: &Cut, window, cx| this.cut(window, cx)))
            .on_action(cx.listener(|this, _: &Copy, window, cx| this.copy(window, cx)))
            .on_action(cx.listener(|this, _: &Paste, window, cx| this.paste(false, window, cx)))
            .on_action(cx.listener(|this, _: &PastePlain, window, cx| this.paste(true, window, cx)))
            .on_drag_move(cx.listener(|this, event, _, cx| this.files_moved(event, cx)))
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                this.dropping = None;
                cx.notify();
            }))
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .when(self.dropping.is_some(), |this| this.bg(theme.drop_target))
            .children(title)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_grow(1.)
                    .child(Surface(cx.entity()))
                    .child(Scrollbar::vertical(&self.scroll_bar)),
            )
            .children(notice)
            .context_menu(|menu, _, _| {
                menu.menu("Cut", Box::new(Cut))
                    .menu("Copy", Box::new(Copy))
                    .menu("Paste", Box::new(Paste))
                    .menu("Paste as plain text", Box::new(PastePlain))
            })
    }
}
