//! What the keyboard does.

use std::mem::discriminant;

use gpui_kit::*;
use sepulkit_link::extensions::Place;

use super::{Copy, Leave, Press, SelectAll, Transcript, parts::Meaning};
use crate::{
    document::Key,
    guard::Presses,
    parts::Part,
    select::Selection,
    spot::{Spot, spots},
};

impl Transcript {
    pub(super) fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        match self.selected {
            Some(selected) => self.copy_text(selected.copy(&self.document), cx),
            None => cx.propagate(),
        }
    }

    pub(super) fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = Selection::all(&self.document);
        self.selection_changed(cx);
    }

    pub(super) fn leave(&mut self, _: &Leave, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_board().is_some() {
            // Whoever has clicked on a cell wants to get back to the prompt with one key.
            self.set_current(None, cx);
            cx.propagate();
        } else if self.current.is_some() {
            self.set_current(None, cx);
            // It can be in a field.
            window.focus(&self.focus, cx);
        } else if self.selected.is_some() {
            self.selection = None;
            self.selection_changed(cx);
        } else {
            self.forget_mention(cx);
            cx.propagate();
        }
    }

    /// The ID of the board that the keyboard has reached.
    fn current_board(&self) -> Option<&str> {
        let (key, Spot::Control(control)) = self.current? else {
            return None;
        };
        match self.view_at(key)?.controls.get(control)? {
            Part::Board(board) => Some(&board.id),
            _ => None,
        }
    }

    /// A key in a panel that has more to do with them than going from one thing to the next.
    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(controls) = self.shared.controls.clone() else {
            return;
        };
        // In a field, they write something.
        if !self.focus.is_focused(window) || !controls.hears_keys(cx) {
            return;
        }
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        let is_plain = !modifiers.modified() && !modifiers.function;
        let board = self.current_board().map(ToOwned::to_owned);
        let meaning = controls.meaning(key, board.as_deref(), cx);
        let is_elsewhere = self.current.is_some() && board.is_none();
        match (key.key.as_str(), meaning) {
            ("enter" | "space", _) if is_plain && is_elsewhere => {
                self.press(&Press, window, cx);
            }
            // Without a board, they go through a list first.
            ("up" | "down", _) if is_plain && meaning != Meaning::Board => {
                let is_next = key.key == "down";
                if meaning == Meaning::Nothing || self.next_entry(is_next).is_some() {
                    self.step(is_next, window, cx);
                } else {
                    self.give_key(event, board, window, cx);
                }
            }
            (_, Meaning::Nothing) => return,
            _ => self.give_key(event, board, window, cx),
        }
        cx.stop_propagation();
    }

    fn give_key(
        &self,
        event: &KeyDownEvent,
        board: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(controls) = self.shared.controls.clone() {
            let event = event.clone();
            window.defer(cx, move |window, cx| {
                controls.key(&event, board.as_deref(), window, cx);
            });
        }
    }

    /// The keyboard has gone to a cell of a board, so that has to be visible.
    pub fn reached_cell(&mut self, key: Key, board: &str, cell: Place, cx: &mut Context<Self>) {
        self.reached(key, board, cx);
        let Some(place) = self.shared.boards.place(board, cell) else {
            self.scroll.reveal(key);
            cx.notify();
            return;
        };
        // A bit of the neighbours, too.
        let margin = self.line();
        let above = self.bounds.top() + margin - place.top();
        let below = place.bottom() + margin - self.bounds.bottom();
        if above > Pixels::ZERO {
            self.scroll_by(-above, cx);
        } else if below > Pixels::ZERO {
            self.scroll_by(below, cx);
        }
    }

    pub(super) fn go_to_prompt(&mut self, is_next: bool, cx: &mut Context<Self>) {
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

    pub(super) fn set_current(&mut self, current: Option<(Key, Spot)>, cx: &mut Context<Self>) {
        if self.current == current {
            return;
        }
        self.current = current;
        self.enter = Presses::default();
        if let Some((key, _)) = current {
            self.scroll.reveal(key);
        }
        cx.notify();
    }

    /// Goes to the next thing that can be opened or pressed, or to the one before. After the last
    /// one, the focus goes on to what's next to the transcript.
    pub(super) fn go_to_spot(
        &mut self,
        is_next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.neighbour(is_next, |_| true) {
            Some(spot) => self.reach(spot, window, cx),
            None => {
                self.set_current(None, cx);
                match is_next {
                    true => window.focus_next(cx),
                    false => window.focus_prev(cx),
                }
            }
        }
    }

    /// In a list of an extension, the arrows go from row to row. Everywhere else, they scroll.
    pub(super) fn step(&mut self, is_next: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.next_entry(is_next) {
            Some(entry) => self.reach(entry, window, cx),
            None => self.scroll_by(self.line() * if is_next { 2.0 } else { -2.0 }, cx),
        }
    }

    /// The row of a list where an arrow leads.
    fn next_entry(&self, is_next: bool) -> Option<(Key, Spot)> {
        let is_entry = |spot: &Spot| matches!(spot, Spot::Entry(_));
        let entry = self.is_panel().then(|| self.neighbour(is_next, is_entry));
        entry.flatten()
    }

    /// The keyboard is here now. If that's a field, keys go there, and otherwise they come here.
    fn reach(&mut self, spot: (Key, Spot), window: &mut Window, cx: &mut Context<Self>) {
        self.set_current(Some(spot), cx);
        window.focus(&self.focus, cx);
        let (key, Spot::Control(control)) = spot else {
            return;
        };
        let control = self
            .view_at(key)
            .and_then(|view| view.controls.get(control));
        if let (Some(control), Some(controls)) = (control.cloned(), self.shared.controls.clone()) {
            window.defer(cx, move |window, cx| controls.reach(&control, window, cx));
        }
    }

    fn neighbour(&self, is_next: bool, is_wanted: impl Fn(&Spot) -> bool) -> Option<(Key, Spot)> {
        let rows = self.document.rows();
        let spots_of = |index: usize| {
            let row = &rows[index];
            let spots = spots(&row.content).into_iter().filter(&is_wanted);
            spots.map(|spot| (row.key, spot))
        };
        let here = self
            .current
            .and_then(|(key, spot)| Some((self.document.find(key)?, spot)));
        let Some((row, spot)) = here else {
            // It starts with what's visible, from the top or from the bottom. A question is more important
            // than everything else.
            let questions = self.document.questions();
            let question = questions.first().map(|(_, range)| range.end - 1);
            let placed = self.scroll.placed().iter().map(|placed| placed.index);
            if question.is_none() && !is_next {
                let mut placed = placed.rev();
                return placed.find_map(|index| spots_of(index).next_back());
            }
            let mut visible = question.into_iter().chain(placed);
            return visible.find_map(|index| spots_of(index).next());
        };
        let all: Vec<(Key, Spot)> = spots_of(row).collect();
        // If it isn't there any more, everything in this row comes after it.
        let at = all.iter().position(|(_, it)| *it == spot);
        if is_next {
            let next = all.get(at.map_or(0, |at| at + 1)).copied();
            next.or_else(|| (row + 1..rows.len()).find_map(|index| spots_of(index).next()))
        } else {
            let before = all[..at.unwrap_or(0)].last().copied();
            before.or_else(|| {
                let mut above = (0..row).rev();
                above.find_map(|index| spots_of(index).next_back())
            })
        }
    }

    /// Where the keyboard is after the rows have changed. What it had reached may be at another
    /// place, or something else may be there now.
    pub(super) fn follow(&self, (key, spot): (Key, Spot)) -> Option<(Key, Spot)> {
        let rows = self.document.rows();
        let Some(index) = self.document.find(key) else {
            let row = &rows[self.document.nearest(key)?];
            let mut spots = spots(&row.content).into_iter();
            // It could be another question, and nobody wants to answer that by accident.
            let spot = spots.find(|spot| matches!(spot, Spot::Toggle | Spot::Link(_)));
            return Some((row.key, spot.unwrap_or(Spot::Toggle)));
        };
        let spots = spots(&rows[index].content);
        if spots.contains(&spot) {
            return Some((key, spot));
        }
        if matches!(spot, Spot::Recording(_)) && spots.contains(&Spot::Toggle) {
            // It's behind that now. The key that pauses it must not start another one.
            return Some((key, Spot::Toggle));
        }
        if let Spot::Image(_) | Spot::Recording(_) = spot {
            // There's another one at the end.
            let kind = discriminant(&spot);
            let other = spots.iter().rfind(|spot| discriminant(*spot) == kind);
            return Some((key, *other.unwrap_or(&spot)));
        }
        let Spot::Link(at) = spot else {
            // It comes back if an answer doesn't get to the host, for example.
            return Some((key, spot));
        };
        // The text before the link is different.
        let links = spots.iter().filter_map(|spot| match spot {
            Spot::Link(start) => Some(*start),
            _ => None,
        });
        let link = links.min_by_key(|start| start.abs_diff(at));
        Some((key, Spot::Link(link.unwrap_or(at))))
    }
}
