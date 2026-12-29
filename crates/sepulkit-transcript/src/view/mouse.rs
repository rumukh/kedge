//! What the mouse does: selecting, copying and links. It's always about what's on the screen, also
//! if the rows have changed since that was drawn.

use std::time::Duration;

use gpui_kit::{
    component::{
        ActiveTheme as _,
        menu::{PopupMenu, PopupMenuItem},
    },
    *,
};
use sepulkit_link::extensions::Place;

use super::{Copy, SelectAll, Transcript, board::Pointed};
use crate::{
    document::{Content, Key},
    link::Link,
    markdown::Kind,
    parts::Part,
    select::{Selected, Selection, Unit, length, whole_code},
    spot::Spot,
    want::Want,
};

/// How far the mouse has to move before a click becomes a selection.
const DRAG: f32 = 4.0;

/// How long the mouse has to rest on a cell before it says what it's about.
const REST: Duration = Duration::from_millis(500);

/// How often the view moves while the user selects beyond its end.
const AUTO_SCROLL: Duration = Duration::from_millis(16);

pub struct PressedMouse {
    at: Point<Pixels>,
    /// Where it is now.
    now: Point<Pixels>,
    link: Option<(Key, Link)>,
    pub is_selecting: bool,
}

impl Transcript {
    /// A button of the mouse was pressed anywhere in the window, and nothing has reacted yet.
    /// `is_here` says whether the mouse is above the list, and nothing covers it there.
    pub(super) fn pressed(
        &mut self,
        event: &MouseDownEvent,
        is_here: bool,
        cx: &mut Context<Self>,
    ) {
        // The last one may have been released where nobody has heard of it.
        self.press = None;
        self.auto_scroll = None;
        self.pressed_cell = None;
        // A menu that opens now is about this place.
        self.mouse = is_here.then_some(event.position);
        self.look_below(cx);
        // Whoever clicks has read it.
        (self.rests, self.resting) = (None, None);
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        base::GlobalState::suppress_text_selection(cx);
        self.set_current(None, cx);
        let mut is_selecting = event.click_count > 1;
        if let Some(place) = self.shared.texts.nearest(event.position) {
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
                selection => *selection = Selection::new(&self.document, place, unit),
            }
        }
        self.press = Some(PressedMouse {
            at: event.position,
            now: event.position,
            link: self.link_below(event.position),
            is_selecting,
        });
        self.selection_changed(cx);
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        is_here: bool,
        cx: &mut Context<Self>,
    ) {
        self.mouse = is_here.then_some(event.position);
        let Some(press) = &mut self.press else {
            if self.look_below(cx) {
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

    pub(super) fn mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_scroll = None;
        if let Some(pressed) = self.pressed_cell.take() {
            // Whoever goes away with the mouse has thought better of it.
            if self.shared.boards.at(event.position) == Some(pressed) {
                self.click_cell(pressed, false, window, cx);
            }
            return;
        }
        let Some(press) = self.press.take().filter(|press| !press.is_selecting) else {
            return;
        };
        let (Some((key, link)), Some((same, other))) =
            (press.link, self.link_below(event.position))
        else {
            return;
        };
        // Its place in the text can have changed in the meantime.
        if key == same && link.target == other.target {
            cx.emit(Want::Open(link.target));
        }
    }

    /// Whoever clicks on a cell goes there. Returns whether it was about one.
    pub(super) fn press_cell(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_right = match event.button {
            MouseButton::Left => false,
            MouseButton::Right => true,
            _ => return false,
        };
        let Some(pointed) = self.shared.boards.at(event.position) else {
            return false;
        };
        let Some((id, hears_right)) = self.board_of(pointed) else {
            return false;
        };
        if is_right && !hears_right {
            return false;
        }
        self.take_keys(window, cx);
        if let Some(controls) = self.shared.controls.clone() {
            if controls.leads(&id, cx) {
                self.current = pointed.control.map(|it| (pointed.row, Spot::Control(it)));
            }
            let cell = pointed.cell;
            window.defer(cx, move |window, cx| controls.go_to(&id, cell, window, cx));
        }
        match is_right {
            true => self.click_cell(pointed, true, window, cx),
            false => self.pressed_cell = Some(pointed),
        }
        cx.notify();
        true
    }

    /// The ID of the board that a cell belongs to, if the user can do something there, and whether
    /// somebody hears about clicks with the right button.
    fn board_of(&self, pointed: Pointed) -> Option<(String, bool)> {
        let control = self.view_at(pointed.row)?.controls.get(pointed.control?)?;
        match control {
            Part::Board(board) => Some((board.id.clone(), board.right_clicks)),
            _ => None,
        }
    }

    fn click_cell(
        &self,
        pointed: Pointed,
        is_right: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some((id, _)), Some(controls)) =
            (self.board_of(pointed), self.shared.controls.clone())
        {
            let cell = pointed.cell;
            window.defer(cx, move |window, cx| {
                controls.click(&id, cell, is_right, window, cx);
            });
        }
    }

    /// Keys come here from now on.
    pub(super) fn take_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        base::GlobalState::suppress_text_selection(cx);
    }

    /// Where a cell of a board is on the screen, for tests.
    pub fn place_of_cell(&self, board: &str, cell: Place) -> Option<Point<Pixels>> {
        let place = self.shared.boards.place(board, cell)?.center();
        self.bounds.contains(&place).then_some(place)
    }

    /// What an extension has to say about the cell below the mouse. A tooltip of GPUI could be above
    /// anything in the window. This one stays within what the extension has drawn, so nobody takes it for
    /// something that Sepulkit says.
    pub(super) fn title(&self, cx: &App) -> Option<Div> {
        /// Below the picture of the mouse.
        const BELOW: Pixels = px(20.0);
        const MARGIN: Pixels = px(4.0);
        let (mouse, pointed) = self.rests.zip(self.pointed)?;
        let (title, board) = self.shared.boards.title(pointed)?;
        let place = match self.is_panel() {
            true => self.bounds,
            false => board.intersect(&self.bounds),
        };
        let theme = cx.theme();
        let title = div()
            .absolute()
            .overflow_hidden()
            .px_2()
            .py_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_md()
            .text_sm()
            .child(title);
        // It goes where there's more space.
        let (left, right) = (mouse.x - place.left(), place.right() - mouse.x);
        let title = match right >= left {
            true => title.left(mouse.x - self.bounds.left()).max_w(right),
            false => title.right(self.bounds.right() - mouse.x).max_w(left),
        };
        let (above, below) = (mouse.y - place.top(), place.bottom() - mouse.y - BELOW);
        Some(match below >= above {
            true => title.top(mouse.y - self.bounds.top() + BELOW).max_h(below),
            false => title
                .bottom(self.bounds.bottom() - mouse.y + MARGIN)
                .max_h(above - MARGIN),
        })
    }

    /// Finds out what's below the mouse. Returns whether it's something else than before.
    pub(super) fn look_below(&mut self, cx: &mut Context<Self>) -> bool {
        let is_other_link = self.look_for_link();
        // While the mouse is pressed, nothing else is meant.
        if self.press.is_some() || self.pressed_cell.is_some() {
            return is_other_link;
        }
        let pointed = self.mouse.and_then(|mouse| self.shared.boards.at(mouse));
        let is_other_cell = pointed != self.pointed;
        if is_other_cell {
            self.pointed = pointed;
            self.rests = None;
            let title = pointed.and_then(|pointed| self.shared.boards.title(pointed));
            self.resting = title.map(|_| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(REST).await;
                    let _ = this.update(cx, |this, cx| {
                        this.rests = this.mouse;
                        cx.notify();
                    });
                })
            });
        }
        is_other_link || is_other_cell
    }

    /// Finds out which link is below the mouse. Returns whether it's another one than before.
    fn look_for_link(&mut self) -> bool {
        // It's about something else while the mouse is pressed.
        if self.press.is_some() {
            return false;
        }
        let link = self.mouse.and_then(|mouse| self.link_below(mouse));
        let is_new = link != self.hovered;
        self.hovered = link;
        is_new
    }

    fn link_below(&self, position: Point<Pixels>) -> Option<(Key, Link)> {
        if !self.bounds.contains(&position) {
            return None;
        }
        let place = self.shared.texts.exact(position)?;
        let link = link_at(&place.content, place.at)?;
        Some((place.key, link.clone()))
    }

    pub(super) fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let selection = self.selection.as_ref();
        self.selected = selection.and_then(|selection| selection.resolve(&self.document));
        cx.notify();
    }

    fn extend_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(press), Some(selection)) = (&self.press, &mut self.selection) else {
            return;
        };
        let (top, bottom) = (self.bounds.top(), self.bounds.bottom());
        let position = point(press.now.x, press.now.y.clamp(top, bottom));
        if let Some(place) = self.shared.texts.nearest(position) {
            selection.extend(place);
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

    pub(super) fn copy_text(&self, text: String, cx: &mut App) {
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Copies all of a piece of code.
    pub(super) fn copy_box(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(first) = self.document.find(key) else {
            return;
        };
        if let Some((_, code)) = self.document.written(first) {
            return self.copy_text(whole_code(&code), cx);
        }
        let last = self.document.end_of_box(first);
        let end = length(&self.document.rows()[last].content);
        let selected = Selected {
            start: (first, 0),
            end: (last, end),
        };
        self.copy_text(selected.copy(&self.document), cx);
    }

    /// What a click with the right button offers.
    pub(super) fn menu(&self, menu: PopupMenu) -> PopupMenu {
        let has_selection = self.selected.is_some();
        let mut menu = menu.action_context(self.focus.clone()).menu_with_enable(
            "Copy",
            Box::new(Copy),
            has_selection,
        );
        if let Some((_, link)) = &self.hovered {
            let address = link.target.describe();
            let copy = PopupMenuItem::new("Copy link").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
            });
            menu = menu.item(copy);
        }
        menu.menu("Select all", Box::new(SelectAll))
    }
}

/// The link at a place in the text of a row.
pub fn link_at(content: &Content, at: usize) -> Option<&Link> {
    if let Content::View(view) = content {
        let text = &view.texts()[view.text_at(at)?];
        return text.rich.link_at(at.checked_sub(text.start)?);
    }
    if let Content::Block { block, .. } = content
        && let Kind::Table(table) = &block.kind
    {
        let mut cells = table.cells();
        let cell = cells.find(|cell| cell.start <= at && at < cell.end())?;
        return cell.text.link_at(at - cell.start);
    }
    content.text()?.link_at(at)
}
