//! What keys, the mouse and the app do in the editor. Everything but the drawing.
//!
//! The view passes on what happens, draws what's here, and gives the [`Event`]s to the app.

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_core::id::PromptId;
use sepulkit_highlight::Span;

use crate::{
    boundaries::{next_word, previous_word},
    code::Colours,
    content::{Draft, Outgoing, Prompt, Selection},
    desk::{Desk, Gone},
    device::Device,
    document::{Document, DocumentId, Mark, READING},
    fragment::{Chip, Fragment, Picture},
    layout::{Caret, Hit, Layout, Location, Shaper, Source, Visible},
    markdown::{Kind, Style},
    suggest::{Query, Suggestion, Suggestions},
};

#[cfg(test)]
mod tests;

/// Pasted text with more lines or bytes than this becomes a chip.
const LONG_PASTE: (usize, usize) = (40, 4_000);

/// Somebody who hits a key twice does it faster than this.
const DOUBLE_PRESS: Duration = Duration::from_millis(500);

/// So long after a key has brought another text onto the screen, the user may hit it again for what
/// was there before.
const DOUBT: Duration = Duration::from_secs(3);

/// What a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Move(To),
    Select(To),
    SelectAll,
    /// Sends or starts a new line. [`Self::ShiftEnter`] does the other one.
    Enter,
    ShiftEnter,
    Send,
    Tab,
    ShiftTab,
    Escape,
    DeleteBack,
    DeleteForward,
    DeleteWordBack,
    DeleteWordForward,
    Undo,
    Redo,
    Toggle(Style),
}

impl Command {
    /// The key, if this shouldn't happen again as long as it's held. After it has worked, there's
    /// mostly another text on the screen.
    pub fn key_to_release(self) -> Option<&'static str> {
        match self {
            Self::Enter | Self::ShiftEnter | Self::Send => Some("enter"),
            Self::Escape => Some("escape"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    PageUp,
    PageDown,
    RowStart,
    RowEnd,
    ParagraphUp,
    ParagraphDown,
    Start,
    End,
}

/// What the app has to know.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The [`Draft`] is different now, so save it soon.
    Changed,
    /// The user is looking for something. Show what there is, see [`Suggestion`].
    Query(Query),
    /// The user has sent this. Save the [`Draft`], give it to the host, and say what became of it.
    ///
    /// If that didn't happen because the app ended, it comes again with the restored draft.
    Send(Outgoing),
    /// The user doesn't want to change the waiting prompt with this key any more. It stays as it
    /// was.
    Kept(String),
    /// The user has tried to send it, but there's an obstacle. They see now what that is.
    Refused,
}

/// What was copied somewhere.
#[derive(Clone, Debug, Default)]
pub struct Copied {
    pub plain: String,
    /// The same with its formatting, if it has any.
    pub markdown: Option<String>,
    /// If it comes from an editor, everything is still there.
    pub original: Option<Fragment>,
}

pub struct Field<S: Shaper> {
    desk: Desk,
    suggestions: Suggestions,
    layout: Layout<S::Glyphs>,
    colours: Colours,
    shaper: S,
    width: f32,
    /// In rows.
    height: f32,
    /// See [`Caret`].
    is_before: bool,
    /// How far from the left edge the cursor would like to be while it moves up and down.
    goal: Option<f32>,
    dragged: Option<Dragged>,
    /// Whether the view has to go to where the cursor is.
    must_reveal: bool,
    enter_sends: bool,
    /// Why nothing can be sent at the moment.
    obstacle: Option<String>,
    /// The user has sent something that's still being pasted.
    sends_later: bool,
    /// The user has chosen from a list that isn't there yet.
    chooses_later: bool,
    /// What the user was asked instead of sending the text, and when.
    asked: Option<(&'static str, Instant)>,
    /// The text as it was when a key has brought it onto the screen, and when that was.
    came_up: Option<(State, Instant)>,
    /// Whether the last key has started a new line. Then it does so again as long as it's held.
    starts_lines: bool,
    /// What has arrived while an input method shows its preview. It would lose track of the text.
    later: Vec<Later>,
    /// The size of the view when it was last shown, and whether the cursor was in it.
    shown: (f32, f32),
    has_shown_caret: bool,
    notice: Option<Notice>,
    events: Vec<Event>,
    has_changed: bool,
}

struct Notice {
    text: String,
    /// The user may be in the middle of something, so it stays until then.
    stays_until: Option<Instant>,
}

/// If two are the same, the user has done nothing to the text in between.
type State = (DocumentId, u64, Selection);

/// What a drag of the mouse goes on from.
struct Dragged {
    unit: Unit,
    /// Always stays selected.
    first: Range<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Character,
    Word,
    Line,
}

enum Later {
    Fill(Mark, Fragment),
    PutBack(PromptId),
    Restore(Box<Draft>),
    SetWaiting(Vec<String>),
    DropUnreadable,
}

impl<S: Shaper> Field<S> {
    pub fn new(shaper: S) -> Self {
        Self {
            desk: Desk::default(),
            suggestions: Suggestions::default(),
            layout: Layout::default(),
            colours: Colours::default(),
            shaper,
            width: 0.,
            height: 1.,
            is_before: false,
            goal: None,
            dragged: None,
            must_reveal: true,
            enter_sends: true,
            obstacle: None,
            sends_later: false,
            chooses_later: false,
            asked: None,
            came_up: None,
            starts_lines: false,
            later: Vec::new(),
            shown: (0., 0.),
            has_shown_caret: true,
            notice: None,
            events: Vec::new(),
            has_changed: false,
        }
    }

    pub fn document(&self) -> &Document {
        self.desk.document()
    }

    /// Whether there's nothing but spaces and empty lines. Chips are more than that.
    pub fn is_blank(&self) -> bool {
        self.document().text().as_str().trim().is_empty()
    }

    pub fn suggestions(&self) -> &Suggestions {
        &self.suggestions
    }

    pub fn shaper(&self) -> &S {
        &self.shaper
    }

    /// Takes other fonts from now on.
    pub fn set_shaper(&mut self, shaper: S) {
        self.shaper = shaper;
        self.layout.reset();
        self.must_reveal = true;
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        let has_changed = std::mem::take(&mut self.has_changed);
        self.events.extend(has_changed.then_some(Event::Changed));
        std::mem::take(&mut self.events)
    }

    /// Something that the user should know. It disappears with the next key.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_ref().map(|notice| notice.text.as_str())
    }

    fn answer_user(&mut self, notice: impl Into<String>) {
        self.notice = Some(Notice {
            text: notice.into(),
            stays_until: None,
        });
    }

    /// For what the user doesn't expect. It stays for a while, also if the user goes on typing.
    pub fn notify(&mut self, notice: impl Into<String>) {
        self.notice = Some(Notice {
            text: notice.into(),
            stays_until: Some(Instant::now() + READING),
        });
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// Call this when the user does something.
    fn turn_page(&mut self) {
        self.notice.take_if(|notice| {
            let end = notice.stays_until;
            end.is_none_or(|end| end <= Instant::now())
        });
    }

    fn state(&self) -> State {
        let document = self.document();
        (document.id(), document.revision(), document.selection())
    }

    fn caret(&self) -> Caret {
        Caret {
            position: self.document().head(),
            is_before: self.is_before,
        }
    }

    /// Everything that changes something goes through here.
    fn act<R>(&mut self, has_typed: bool, action: impl FnOnce(&mut Self) -> R) -> R {
        let state = |this: &Self| (this.document().id(), this.document().revision());
        let before: (DocumentId, u64) = state(self);
        let result = action(self);
        if self.document().composing().is_none() {
            for later in std::mem::take(&mut self.later) {
                self.arrive(later);
            }
            if self.sends_later && !self.document().has_marks() {
                self.send_now();
            }
        }
        if state(self) != before {
            self.is_before = false;
            self.must_reveal = true;
            self.has_changed = true;
        }
        let query = self.suggestions.update(self.desk.document(), has_typed);
        if let Some(query) = query {
            self.chooses_later = false;
            self.events.push(Event::Query(query));
        }
        result
    }
}

/// Keys.
impl<S: Shaper> Field<S> {
    /// Returns false if the key means nothing here, so that others can have it.
    pub fn run(&mut self, command: Command) -> bool {
        self.turn_page();
        self.sends_later = false;
        self.starts_lines = false;
        let goal = self.goal.take();
        let has_typed = matches!(
            command,
            Command::DeleteBack | Command::DeleteForward | Command::DeleteWordBack
        );
        let is_done = self.act(has_typed, |this| {
            this.desk.document_mut().finish_composition();
            this.run_in_list(command) || this.run_in_text(command, goal)
        });
        self.must_reveal |= is_done;
        is_done
    }

    /// The same for a key that has already done something here and that the user still holds.
    pub fn repeat(&mut self, command: Command) -> bool {
        let goes_on =
            self.starts_lines && !self.sends(command) && self.suggestions.list().is_none();
        command.key_to_release().is_some() && !goes_on || self.run(command)
    }
    fn sends(&self, command: Command) -> bool {
        match command {
            Command::Enter => self.enter_sends && !self.is_in_code(),
            Command::ShiftEnter => !self.enter_sends,
            _ => command == Command::Send,
        }
    }

    fn run_in_list(&mut self, command: Command) -> bool {
        let Some(list) = self.suggestions.list() else {
            return false;
        };
        match command {
            Command::Move(To::Up) => self.suggestions.select(-1),
            Command::Move(To::Down) => self.suggestions.select(1),
            Command::Enter | Command::Tab if list.items().is_empty() => {
                // The second time, the user doesn't want to wait.
                self.chooses_later = list.is_waiting() && !self.chooses_later;
                if !self.chooses_later {
                    self.suggestions.dismiss();
                }
                self.chooses_later
            }
            Command::Enter => self.choose_from_list(None, false),
            Command::Tab => self.choose_from_list(None, true),
            Command::Escape => self.suggestions.dismiss(),
            _ => false,
        }
    }

    /// Returns false if only the space after it is missing, unless that's what the user wants.
    fn choose_from_list(&mut self, index: Option<usize>, wants_space: bool) -> bool {
        let Some((mut range, new)) = self.suggestions.choose(index) else {
            return false;
        };
        let document = self.desk.document_mut();
        let (typed, rest) = document.text().as_str().split_at(range.end);
        let is_there = new.chips().is_empty() && typed[range.start..] == *new.text().trim_end();
        if is_there && !wants_space {
            return false;
        }
        // The space after it is already there.
        range.end += usize::from(rest.starts_with(' '));
        document.insert_at(range, new);
        true
    }

    fn run_in_text(&mut self, command: Command, goal: Option<f32>) -> bool {
        if self.sends(command) {
            self.send_now();
            return true;
        }
        let document = self.desk.document_mut();
        match command {
            Command::Move(to) => self.go(to, false, goal),
            Command::Select(to) => self.go(to, true, goal),
            Command::SelectAll => {
                document.select_all();
                document.take_news();
            }
            Command::Enter | Command::ShiftEnter | Command::Send => {
                document.new_line();
                self.starts_lines = true;
            }
            Command::Tab if document.can_indent() => document.indent(),
            Command::ShiftTab if document.can_indent() => document.outdent(),
            Command::Tab | Command::ShiftTab => return false,
            Command::Escape => return self.stop_changing_now(),
            Command::DeleteBack => document.delete_back(),
            Command::DeleteForward => document.delete_forward(),
            Command::DeleteWordBack => document.delete_word_back(),
            Command::DeleteWordForward => document.delete_word_forward(),
            Command::Undo => _ = document.undo(),
            Command::Redo => _ = document.redo(),
            Command::Toggle(style) => document.toggle(style),
        }
        true
    }

    /// Whether the user is writing code, where lines are short and Enter should never send. After
    /// the last line of a code block, it does again.
    fn is_in_code(&self) -> bool {
        let document = self.document();
        let line = document.text().line_at(document.head());
        let kind = |line: usize| {
            let is_there = line < document.text().line_count();
            is_there.then(|| document.style(line).kind)
        };
        match document.style(line).kind {
            Kind::Code | Kind::OpenFence => true,
            Kind::Fence => matches!(kind(line + 1), Some(Kind::Code | Kind::Fence)),
            _ => false,
        }
    }

    fn go(&mut self, to: To, is_selecting: bool, goal: Option<f32>) {
        // Whoever moves the cursor looks at the text.
        self.desk.document_mut().take_news();
        let is_vertical = matches!(to, To::Up | To::Down);
        if is_vertical && !is_selecting && self.desk.recall(to == To::Up) {
            return;
        }
        self.sync();
        let caret = self.caret();
        let document = self.desk.document();
        let from = Source {
            document,
            shaper: &self.shaper,
        };
        let text = document.text();
        let at = caret.position;
        let line = text.line_at(at);
        let to_position = |position: usize| Caret {
            position,
            is_before: position < at,
        };
        let target = match to {
            To::Left | To::Right => {
                let is_right = to == To::Right;
                if document.has_selection() && !is_selecting {
                    let is_end = is_right != self.layout.is_rtl(from, at);
                    let selected = document.selected();
                    to_position(if is_end { selected.end } else { selected.start })
                } else {
                    self.layout.move_by_character(from, caret, is_right)
                }
            }
            To::WordLeft | To::WordRight => {
                let is_forward = (to == To::WordRight) != self.layout.is_rtl(from, at);
                let next = if is_forward { next_word } else { previous_word };
                to_position(next(text.as_str(), at))
            }
            To::Up | To::Down | To::PageUp | To::PageDown => {
                let page = f32::max(self.height.floor() - 1., 1.);
                let rows = match to {
                    To::Up => -1.,
                    To::Down => 1.,
                    To::PageUp => -page,
                    _ => page,
                };
                if !is_vertical {
                    self.layout.scroll(from, rows);
                }
                let x = goal.unwrap_or_else(|| self.layout.locate(from, caret).x);
                self.goal = Some(x);
                let next = self.layout.move_by_rows(from, caret, rows as isize, x);
                next.unwrap_or_else(|| to_position(if rows < 0. { 0 } else { text.len() }))
            }
            To::RowStart => self.layout.row_edge(from, caret, false),
            To::RowEnd => self.layout.row_edge(from, caret, true),
            To::ParagraphUp => {
                let start = text.line_start(line);
                let is_there = at == start && line > 0;
                to_position(text.line_start(line - usize::from(is_there)))
            }
            To::ParagraphDown if line + 1 < text.line_count() => {
                to_position(text.line_start(line + 1))
            }
            To::Start => to_position(0),
            To::ParagraphDown | To::End => to_position(text.len()),
        };
        let anchor = if is_selecting {
            document.selection().anchor
        } else {
            target.position
        };
        self.select(anchor, target);
    }

    fn select(&mut self, anchor: usize, head: Caret) {
        self.desk.document_mut().select(anchor, head.position);
        self.is_before = head.is_before;
    }

    /// What the user types, also with an input method.
    pub fn type_text(&mut self, text: &str) {
        self.turn_page();
        self.sends_later = false;
        self.goal = None;
        self.act(true, |this| {
            let document = this.desk.document_mut();
            if document.composing().is_some() {
                document.commit(text);
            } else if !text.is_empty() {
                document.type_text(text);
            }
        });
        self.must_reveal |= !text.is_empty();
    }

    /// Shows what an input method suggests. `cursor` counts bytes in the text.
    pub fn compose(&mut self, text: &str, cursor: Option<Range<usize>>) {
        self.turn_page();
        self.sends_later = false;
        self.goal = None;
        self.act(true, |this| {
            let document = this.desk.document_mut();
            if document.composing().is_some() || !text.is_empty() {
                document.compose(text, cursor);
            }
        });
    }

    /// For input methods that change what's already there.
    pub fn select_range(&mut self, range: Range<usize>) {
        self.act(false, |this| {
            this.desk.document_mut().select(range.start, range.end);
        });
    }

    /// Keeps the preview of the input method as it is. Returns false if there is none.
    pub fn finish_composition(&mut self) -> bool {
        let is_composing = self.document().composing().is_some();
        if is_composing {
            self.act(true, |this| this.desk.document_mut().finish_composition());
        }
        is_composing
    }
}

/// The mouse. All points count from the left edge of the text and the upper edge of the view, and
/// `y` counts in rows.
impl<S: Shaper> Field<S> {
    pub fn press(&mut self, x: f32, y: f32, clicks: usize, is_extending: bool) {
        self.turn_page();
        self.goal = None;
        self.act(false, |this| {
            let hit = this.hit(x, y);
            let unit = match clicks {
                0 | 1 => Unit::Character,
                2 => Unit::Word,
                _ => Unit::Line,
            };
            let first = if is_extending {
                let anchor = this.document().selection().anchor;
                anchor..anchor
            } else {
                this.unit_at(unit, &hit)
            };
            this.dragged = Some(Dragged { unit, first });
            this.drag_to_hit(&hit);
            this.desk.document_mut().take_news();
        });
    }

    /// Selects from where the mouse was pressed up to a point. If that's outside of the view, the
    /// view scrolls a little. Returns whether to do it again soon.
    pub fn drag(&mut self, x: f32, y: f32) -> bool {
        if self.dragged.is_none() {
            return false;
        }
        self.act(false, |this| {
            let outside = if y < 0. {
                y
            } else {
                f32::max(y - this.height, 0.)
            };
            if outside != 0. {
                // The further away, the faster.
                this.scroll((outside * 0.2).clamp(-2., 2.));
            }
            let hit = this.hit(x, y.clamp(0., f32::max(this.height - 0.01, 0.)));
            this.drag_to_hit(&hit);
            outside != 0.
        })
    }

    pub fn release(&mut self) {
        self.dragged = None;
    }

    /// Before a menu for the selection opens, a click next to it moves the cursor.
    pub fn press_for_menu(&mut self, x: f32, y: f32) {
        let hit = self.hit(x, y);
        let selected = self.document().selected();
        let is_inside = hit.character.is_some_and(|character| {
            selected.start <= character.range.start && character.range.end <= selected.end
        });
        if !is_inside {
            self.press(x, y, 1, false);
            self.release();
        }
    }

    pub fn hit(&mut self, x: f32, y: f32) -> Hit {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.hit(from, x, y)
    }

    fn unit_at(&self, unit: Unit, hit: &Hit) -> Range<usize> {
        let position = hit.caret.position;
        let document = self.document();
        let character = hit.character.as_ref();
        match unit {
            // A click on a chip selects it, but at its edges there's room for the cursor.
            Unit::Character => match character {
                Some(character)
                    if character.is_in_the_middle
                        && document.chip_at(character.range.start).is_some() =>
                {
                    character.range.clone()
                }
                _ => position..position,
            },
            Unit::Word => {
                document.word_at(character.map_or(position, |character| character.range.start))
            }
            Unit::Line => document.line_around(position),
        }
    }

    fn drag_to_hit(&mut self, hit: &Hit) {
        let Some(Dragged { unit, first }) = &self.dragged else {
            return;
        };
        let last = self.unit_at(*unit, hit);
        let (anchor, head) = if last.start < first.start {
            (first.end, last.start)
        } else {
            (first.start, last.end.max(first.end))
        };
        let is_before = if head == hit.caret.position {
            hit.caret.is_before
        } else {
            head < anchor
        };
        self.select(
            anchor,
            Caret {
                position: head,
                is_before,
            },
        );
    }
}

/// Where everything is.
impl<S: Shaper> Field<S> {
    fn sync(&mut self) {
        let document = self.desk.document_mut();
        let damage = self.layout.update(document, self.width);
        self.colours.update(document, &damage);
    }

    /// The colours of a line of code that's in the view.
    pub fn colours(&self, line: usize) -> &[Span] {
        self.colours.spans(line)
    }

    /// The number of rows in a view of the given width, up to a limit.
    pub fn count_rows(&mut self, width: f32, limit: usize) -> usize {
        self.width = width;
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.count_rows(from, limit)
    }

    /// Everything that's visible in a view of the given size. Its height counts in rows.
    pub fn show(&mut self, width: f32, height: f32) -> Vec<Visible<S::Glyphs>> {
        if (width, height) != self.shown {
            // The cursor doesn't disappear when the window gets smaller.
            self.must_reveal |= self.has_shown_caret;
            self.shown = (width, height);
        }
        (self.width, self.height) = (width, height);
        self.sync();
        let caret = self.caret();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        if std::mem::take(&mut self.must_reveal) {
            self.layout.reveal(from, caret, height);
        }
        let visible = self.layout.visible(from, height);
        if let (Some(first), Some(last)) = (visible.first(), visible.last()) {
            let lines = first.line..last.line + 1;
            self.colours.prepare(self.desk.document(), lines);
        }
        let location = self.layout.locate(from, caret);
        let y = self.layout.distance(from, location);
        self.has_shown_caret = y > -1. && y < height;
        visible
    }

    /// Where a position is, and how many rows it's below the upper edge of the view.
    pub fn locate(&mut self, caret: Caret) -> (Location, f32) {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        let location = self.layout.locate(from, caret);
        (location, self.layout.distance(from, location))
    }

    pub fn locate_cursor(&mut self) -> (Location, f32) {
        self.locate(self.caret())
    }

    pub fn scroll(&mut self, rows: f32) {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.scroll(from, rows);
    }

    /// How many rows are above the view, and how many there are in total.
    pub fn extent(&mut self) -> (f32, f32) {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.extent(from)
    }

    pub fn scroll_to(&mut self, above: f32) {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.scroll_to(from, above);
    }

    /// See [`Layout::improve`].
    pub fn improve(&mut self, has_time: impl FnMut() -> bool) -> bool {
        self.sync();
        let from = Source {
            document: self.desk.document(),
            shaper: &self.shaper,
        };
        self.layout.improve(from, has_time)
    }
}

/// Sending, and everything else that the app has to do with.
impl<S: Shaper> Field<S> {
    pub fn set_enter_sends(&mut self, enter_sends: bool) {
        self.enter_sends = enter_sends;
    }

    /// `None` if prompts can be sent, or else why not.
    pub fn set_obstacle(&mut self, obstacle: Option<String>) {
        let is_shown = self.notice.is_some() && self.notice() == self.obstacle.as_deref();
        self.obstacle = obstacle;
        if is_shown {
            // The user still wants to send it, so they see what's in the way now.
            self.notice = None;
            if let Some(obstacle) = self.obstacle.clone() {
                self.answer_user(obstacle);
            }
        }
    }

    pub fn send(&mut self) {
        self.act(false, |this| {
            this.desk.document_mut().finish_composition();
            this.send_now();
        });
    }

    fn send_now(&mut self) {
        self.sends_later = false;
        self.suggestions.dismiss();
        if let Some(obstacle) = &self.obstacle {
            self.answer_user(obstacle.clone());
            self.events.push(Event::Refused);
        } else if let Some(question) = self.question() {
            self.answer_user(question);
        } else if self.document().has_marks() {
            // What's still being pasted belongs to it.
            self.sends_later = true;
        } else if self.drop_unreadable() {
            // Undo can bring such an image back. The user knows now that it's missing.
            self.desk.document_mut().take_news();
            self.asked = Some((UNREADABLE, Instant::now()));
        } else {
            let before = self.document().id();
            let ready = self.desk.send();
            self.events.extend(ready.into_iter().map(Event::Send));
            if self.document().id() != before {
                self.come_up();
            }
        }
    }

    /// Call this if Enter has brought this text onto the screen, and not something in it.
    pub fn come_up(&mut self) {
        self.came_up = Some((self.state(), Instant::now()));
    }

    /// What the user should think about before the text is sent. Only what the user has seen may go
    /// out.
    fn question(&mut self) -> Option<&'static str> {
        let state = self.state();
        let came_up = self.came_up.take();
        let came_up = came_up.is_some_and(|(text, at)| text == state && at.elapsed() < DOUBT);
        let question = if self.desk.document_mut().take_news() {
            NEWS
        } else if came_up && !self.is_blank() {
            CAME_UP
        } else {
            // Nobody answers a question that fast.
            let asked = self.asked.filter(|(_, at)| at.elapsed() < DOUBLE_PRESS);
            return asked.map(|(question, _)| question);
        };
        self.asked = Some((question, Instant::now()));
        Some(question)
    }

    fn drop_unreadable(&mut self) -> bool {
        let kept = self.desk.drop_unreadable();
        let has_some = kept.is_some();
        if has_some {
            self.notify(UNREADABLE);
        }
        let kept = kept.unwrap_or_default().into_iter();
        self.events.extend(kept.map(Event::Kept));
        has_some
    }

    /// Whether a prompt that the user has sent is still here, because it waits for an image.
    pub fn is_leaving(&self) -> bool {
        self.desk.is_leaving()
    }

    /// See [`Desk::is_busy`].
    pub fn is_busy(&self) -> bool {
        self.desk.is_busy()
    }

    /// The app has a prompt, and nothing can happen to it any more.
    pub fn arrived(&mut self, id: PromptId) {
        self.has_changed |= self.desk.arrived(id);
    }

    /// The app couldn't do anything with a prompt.
    pub fn failed(&mut self, id: PromptId, reason: String) {
        self.notify(reason);
        self.put_back(id);
    }

    /// The same if somebody else tells the user why.
    pub fn put_back(&mut self, id: PromptId) {
        self.arrive_soon(Later::PutBack(id));
    }

    /// See [`Desk::set_waiting`]. Returns false if that's nothing new.
    pub fn set_waiting(&mut self, keys: Vec<String>) -> bool {
        // Only the last list counts.
        self.later
            .retain(|later| !matches!(later, Later::SetWaiting(_)));
        let is_new = !self.desk.are_waiting(&keys);
        if is_new {
            self.arrive_soon(Later::SetWaiting(keys));
        }
        is_new
    }

    /// For changes that don't come from the user. Nothing goes on then that was meant for the text
    /// as it was before.
    fn change_by_itself<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        let state = |this: &Self| (this.document().id(), this.document().revision());
        let before = state(self);
        let result = change(self);
        if state(self) != before {
            if self.sends_later && self.notice.is_none() {
                self.notify(NEWS);
            }
            self.turn_to_another();
        }
        result
    }

    /// Shows a waiting prompt for the user to change, see [`Desk::change`].
    pub fn change(&mut self, key: String, prompt: Prompt) {
        if self.changing() == Some(&key) {
            return;
        }
        self.act(false, |this| {
            this.turn_page();
            if let Some((left, is_changed)) = this.leave_waiting() {
                this.events.extend(left.map(Event::Kept));
                if is_changed {
                    // Without a word, the user could think that they were sent.
                    this.answer_user(LEFT);
                }
            }
            this.desk.document_mut().finish_composition();
            if this.desk.change(key, prompt) {
                this.answer_user(OUTDATED);
            }
        });
    }

    /// See [`Desk::is_away`].
    pub fn is_away(&self) -> bool {
        self.desk.is_away()
    }

    pub fn changing(&self) -> Option<&str> {
        self.desk.changing()
    }

    /// Goes back to the draft. The waiting prompt stays as it was.
    pub fn stop_changing(&mut self) {
        self.act(false, Self::stop_changing_now);
    }

    /// Returns whether there was something to stop.
    fn stop_changing_now(&mut self) -> bool {
        let left = self.leave_waiting();
        let was_changing = left.is_some();
        let kept = left.and_then(|(key, _)| key);
        self.events.extend(kept.map(Event::Kept));
        was_changing
    }

    /// Returns what [`Desk::leave`] says.
    fn leave_waiting(&mut self) -> Option<(Option<String>, bool)> {
        self.turn_to_another();
        self.desk.leave()
    }

    /// What was about to happen isn't about the text that comes now.
    fn turn_to_another(&mut self) {
        self.sends_later = false;
        self.chooses_later = false;
    }

    pub fn draft(&self) -> Draft {
        let draft = self.desk.draft();
        let mut late = self.later.iter().filter_map(|later| match later {
            Later::Restore(draft) => Some(draft.as_ref().clone()),
            _ => None,
        });
        let Some(first) = late.next() else {
            return draft;
        };
        // Until an input method is done, another draft can't be shown, but it must not get lost.
        let mut desk = Desk::default();
        for draft in [draft, first].into_iter().chain(late) {
            desk.restore(draft);
        }
        desk.draft()
    }

    pub fn restore(&mut self, draft: Draft) {
        self.arrive_soon(Later::Restore(Box::new(draft)));
    }

    /// The agent is on another device from now on, so the chips have to change.
    pub fn move_to(&mut self, from: Device, to: Device) {
        // What has waited for an input method to finish is for the device from before as well.
        self.finish_composition();
        // An open list has the files of that device, so the app has to look again.
        let is_looking = self.suggestions.close();
        self.act(is_looking, |this| {
            this.turn_to_another();
            this.desk.change_chips(|chip| from.bring(chip, to));
        });
        self.has_changed = true;
    }

    pub fn set_earlier(&mut self, prompts: Vec<Prompt>) {
        self.desk.set_earlier(prompts);
    }

    pub fn set_commands(&mut self, commands: Vec<String>) {
        self.suggestions.set_commands(commands);
    }

    /// Shows what the app has found, see [`Suggestions::answer`].
    pub fn answer(&mut self, id: u64, items: Vec<Suggestion>, is_last: bool) {
        if !self.suggestions.answer(id, items, is_last) || !self.chooses_later {
            return;
        }
        let has_items = self
            .suggestions
            .list()
            .is_some_and(|it| !it.items().is_empty());
        self.chooses_later = !is_last && !has_items;
        if has_items {
            self.choose(None);
        }
    }

    /// Takes an entry of the list, or the selected one.
    pub fn choose(&mut self, index: Option<usize>) {
        self.act(false, |this| this.choose_from_list(index, true));
    }
}

/// What comes from somewhere else, and maybe later.
impl<S: Shaper> Field<S> {
    /// After the selection was copied, it can go.
    pub fn delete_selection(&mut self) {
        self.act(false, |this| {
            this.desk.document_mut().delete_selection();
        });
    }

    /// Remembers where something will be pasted, because it can take a while to get it.
    pub fn start_paste(&mut self) -> Mark {
        self.finish_composition();
        self.desk.document_mut().mark()
    }

    /// `None` if there was nothing to paste.
    pub fn paste(&mut self, mark: Mark, copied: Option<Copied>, is_plain: bool) {
        let Some(document) = self.desk.marked(mark) else {
            return;
        };
        let start = document.marked(mark).map_or(0, |range| range.start);
        let line = document.text().line_at(start);
        let is_code = document.style(line).kind.is_code();
        // Without what the user wanted to paste, it isn't what the user wanted to send.
        self.sends_later &= copied.is_some();
        let new = copied.map(|copied| match copied {
            Copied {
                original: Some(original),
                ..
            } if !is_plain => original,
            Copied {
                markdown: Some(markdown),
                ..
            } if !is_plain && !is_code => shortened(&markdown),
            Copied { plain, .. } if is_plain => Fragment::from_text(&plain),
            Copied { plain, .. } => shortened(&plain),
        });
        self.arrive_soon(Later::Fill(mark, new.unwrap_or_default()));
    }

    /// Puts chips at the cursor, apart from the words around them.
    pub fn insert_chips(&mut self, chips: Vec<Chip>) {
        self.act(false, |this| {
            this.desk.document_mut().finish_composition();
            let document = this.document();
            let new = with_spaces(chips, document, &document.selected());
            this.desk.document_mut().insert(new);
        });
    }

    /// The same for a paste, which comes to its own place.
    pub fn paste_chips(&mut self, mark: Mark, chips: Vec<Chip>) {
        let document = self.desk.marked(mark);
        if let Some((document, range)) = document.and_then(|it| Some((it, it.marked(mark)?))) {
            let new = with_spaces(chips, document, &range);
            self.arrive_soon(Later::Fill(mark, new));
        }
    }

    /// Whether something is still being pasted there.
    pub fn is_pasting(&self, mark: Mark) -> bool {
        self.desk.marked(mark).is_some()
    }

    /// Replaces the chip of a long pasted text with the text itself.
    pub fn unfold(&mut self, position: usize) -> bool {
        let Some(Chip::Pasted(pasted)) = self.document().chip_at(position) else {
            return false;
        };
        let new = Fragment::from_text(&pasted.text);
        let end = position + crate::text::CHIP.len_utf8();
        self.act(false, |this| {
            this.desk.document_mut().insert_at(position..end, new);
        });
        true
    }

    /// Call this when an image was read, or turned out to be unreadable. Returns whether it's from
    /// here.
    pub fn picture_arrived(&mut self, picture: &Picture) -> bool {
        if !self.desk.has_picture(picture) {
            return false;
        }
        self.has_changed = true;
        // An input method can show a preview for a long time, and that's no reason to wait.
        let ready = self.desk.ready();
        self.events.extend(ready.into_iter().map(Event::Send));
        self.arrive_soon(Later::DropUnreadable);
        true
    }

    fn arrive_soon(&mut self, later: Later) {
        self.later.push(later);
        self.act(false, |_| ());
    }

    fn arrive(&mut self, later: Later) {
        // It may be for a text that isn't shown now.
        self.has_changed |= !matches!(later, Later::SetWaiting(_));
        let gone = match later {
            // The user has asked for this one.
            Later::Fill(mark, new) => {
                self.desk.fill(mark, new);
                None
            }
            Later::PutBack(id) => self.change_by_itself(|this| {
                this.desk.put_back(id);
                None
            }),
            Later::Restore(draft) => self.change_by_itself(|this| {
                let again = this.desk.restore(*draft);
                this.events.extend(again.into_iter().map(Event::Send));
                this.desk.let_go()
            }),
            Later::SetWaiting(keys) => self.change_by_itself(|this| this.desk.set_waiting(keys)),
            Later::DropUnreadable => self.change_by_itself(|this| {
                this.drop_unreadable();
                let ready = this.desk.ready();
                this.events.extend(ready.into_iter().map(Event::Send));
                None
            }),
        };
        if let Some(gone) = gone {
            self.has_changed = true;
            self.notify(match gone {
                Gone::NewPrompt => IS_NEW,
                Gone::Closed => IS_CLOSED,
                Gone::InDraft => IS_IN_DRAFT,
            });
        }
    }
}

const NEWS: &str = "The text has changed by itself. Look at it, then send it again.";
const CAME_UP: &str = "This is your draft from before. Send again if it's ready.";
const UNREADABLE: &str = "An image couldn't be read.";
const LEFT: &str = "What you were writing isn't sent, but it's still there.";
const OUTDATED: &str =
    "This prompt was changed somewhere else. What you made of it is in your draft now.";
const IS_NEW: &str = "This prompt isn't waiting any more. What you send now will be a new one.";
const IS_CLOSED: &str = "That prompt isn't waiting any more.";
const IS_IN_DRAFT: &str =
    "A prompt that you had changed isn't waiting any more. Your version is in the draft now.";

/// Chips at a certain place, apart from the words around it.
fn with_spaces(chips: Vec<Chip>, document: &Document, range: &Range<usize>) -> Fragment {
    let text = document.text().as_str();
    let (before, after) = (&text[..range.start], &text[range.end..]);
    let is_apart = before
        .chars()
        .next_back()
        .is_none_or(|last| last.is_whitespace() || "([{\"'`".contains(last));
    let space = || Fragment::from_text(" ");
    let mut new = Fragment::default();
    if !is_apart {
        new.push(space());
    }
    for (index, chip) in chips.into_iter().enumerate() {
        if index > 0 {
            new.push(space());
        }
        new.push(Fragment::from_chip(chip));
    }
    if !after.starts_with(|next: char| next.is_whitespace() || next.is_ascii_punctuation()) {
        new.push(space());
    }
    new
}

/// A very long text as a chip, so that it doesn't bury the rest.
fn shortened(text: &str) -> Fragment {
    let fragment = Fragment::from_text(text);
    let (lines, bytes) = LONG_PASTE;
    let is_long = fragment.len() > bytes || fragment.text().lines().nth(lines).is_some();
    if is_long {
        let text: Arc<str> = fragment.text().into();
        Fragment::from_chip(Chip::Pasted(Arc::new(text.into())))
    } else {
        fragment
    }
}
