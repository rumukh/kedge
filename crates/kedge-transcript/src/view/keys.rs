//! What the keyboard does.

use gpui_kit::*;

use super::{Copy, Leave, SelectAll, Transcript};
use crate::{
    document::Key,
    guard::Presses,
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

    pub(super) fn leave(&mut self, _: &Leave, _: &mut Window, cx: &mut Context<Self>) {
        if self.current.is_some() {
            self.set_current(None, cx);
        } else if self.selected.is_some() {
            self.selection = None;
            self.selection_changed(cx);
        } else {
            cx.propagate();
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
            let questions = self.document.questions();
            let question = questions.first().map(|(_, range)| range.end - 1);
            let visible = self.scroll.placed().iter().map(|placed| placed.index);
            let mut visible = question.into_iter().chain(visible);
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
