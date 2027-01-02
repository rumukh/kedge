//! Which rows of a list are visible and where, without knowing anything about windows.
//!
//! The first visible row is the anchor: it stays where it is, whatever happens above or below it.
//! So nothing moves while somebody reads, also if older turns are loaded, or if a row above turns
//! out to be higher than expected. Only at the end of the list, the view follows what's new. It
//! stops when the user scrolls up, and only the user can bring it back.
//!
//! Rows are measured when they become visible. Until then, their heights are estimates. Only the
//! scroll bar and long jumps use these.

use std::{collections::HashMap, hash::Hash, ops::Range};

use crate::document::Change;

/// A smaller difference than this is an error in the calculation. Everything is in pixels.
const TINY: f32 = 0.5;

/// How far down a place comes that somebody has looked for, as a share of the view.
const SHOWN: f32 = 0.35;

/// How much of what somebody has opened should be visible, as a share of the view, if there's so much of it.
const OPENED: f32 = 0.5;

/// If a smaller share of that is visible, it's worth moving the row that was opened. Otherwise, that one stays
/// below the mouse, so that another click closes it.
const ENOUGH: f32 = 0.5;

/// What's known about a row before it's visible.
#[derive(Clone, Copy, Debug)]
pub struct Item<K> {
    pub key: K,
    /// An estimate.
    pub height: f32,
    /// Whether its place matters to the user. The row that stands for older turns has none,
    /// because these come below it.
    pub is_content: bool,
}

#[derive(Clone, Copy, Debug)]
struct Row<K> {
    item: Item<K>,
    /// The height has been measured, and nothing has changed since then.
    is_known: bool,
}

/// A row on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub index: usize,
    /// How far its top is below the top of the view.
    pub top: f32,
    pub height: f32,
}

impl Placed {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// What the next layout has to achieve.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal<K> {
    /// The anchor stays where it is.
    Stay,
    /// The end of the last row is at the end of the view, now and later.
    End,
    /// The user has done something. So the anchor stays where it is, but if the end is visible
    /// then, the view follows from now on.
    StayOrEnd,
    /// This row becomes visible as a whole. If the end is visible then, the view follows.
    Reveal(K),
    /// A place in this row becomes visible, and so much of the row is above that.
    Show(K, f32),
    /// The user has opened the first of these rows, and what's in there ends with the second one. The first
    /// one only moves if there isn't [`ENOUGH`] of that to see below it.
    Open(K, K),
}

#[derive(Debug)]
pub struct Scroll<K> {
    rows: Vec<Row<K>>,
    width: f32,
    height: f32,
    /// The space before the first row and after the last one.
    margins: (f32, f32),
    anchor: usize,
    /// How far the top of the anchor is below the top of the view. It's usually negative.
    offset: f32,
    /// The same as a share of the anchor's height, while that isn't known.
    share: Option<f32>,
    goal: Goal<K>,
    placed: Vec<Placed>,
    is_end_visible: bool,
    /// Whether the view goes on with what's new when it's at the end.
    follows: bool,
    moves: usize,
}

impl<K: Copy + Eq + Hash> Scroll<K> {
    /// It's at the end until the user scrolls. Until somebody knows better, estimates are for this
    /// width.
    pub fn new(margins: (f32, f32), width: f32) -> Self {
        Self {
            rows: Vec::new(),
            width,
            height: 0.0,
            margins,
            anchor: 0,
            offset: margins.0,
            share: None,
            goal: Goal::End,
            placed: Vec::new(),
            is_end_visible: true,
            follows: true,
            moves: 0,
        }
    }

    /// The same for a list that people read from its start. It never follows what's new.
    pub fn from_start(margins: (f32, f32), width: f32) -> Self {
        Self {
            goal: Goal::Stay,
            follows: false,
            ..Self::new(margins, width)
        }
    }

    /// How often somebody has moved the view. What happens in the list doesn't count.
    pub fn moves(&self) -> usize {
        self.moves
    }

    fn aim(&mut self, goal: Goal<K>) {
        self.goal = goal;
        self.moves += 1;
    }

    pub fn is_following(&self) -> bool {
        self.goal == Goal::End
    }

    /// Whether the end of the last row was visible the last time.
    pub fn is_end_visible(&self) -> bool {
        self.is_end_visible
    }

    /// What was visible the last time, without rows that are gone by now.
    pub fn placed(&self) -> &[Placed] {
        &self.placed
    }

    pub fn find(&self, index: usize) -> Option<&Placed> {
        self.placed.iter().find(|placed| placed.index == index)
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    /// The rows that are visible, and all that aren't further away from them than this, as far as the
    /// heights are right.
    pub fn near(&self, distance: f32) -> Range<usize> {
        let (Some(first), Some(last)) = (self.placed.first(), self.placed.last()) else {
            return 0..0;
        };
        let count = |rest: f32, rows: &mut dyn Iterator<Item = &Row<K>>| {
            let mut rest = rest;
            let is_near = |row: &&Row<K>| {
                let is_near = rest > 0.0;
                rest -= row.item.height;
                is_near
            };
            rows.take_while(is_near).count()
        };
        // Some of the first row can be above the view already.
        let above = count(
            distance + first.top,
            &mut self.rows[..first.index].iter().rev(),
        );
        let end = last.index + 1;
        let rest = self.rows.get(end..).unwrap_or_default();
        let below = count(distance + self.height - last.bottom(), &mut rest.iter());
        first.index - above..end + below
    }

    /// Takes over changes of the list. `item` says what's in a row after all changes.
    pub fn change(&mut self, changes: &[Change], mut item: impl FnMut(usize) -> Item<K>) {
        // Whoever reads from the start wants to see what comes before it, unless they went on.
        let is_at_start = !self.follows && self.anchor == 0 && self.offset >= self.margins.0 - TINY;
        let mut changed = changes.iter();
        let is_exchange = changed.all(|change| self.is_exchange(change.old.len(), change.new));
        for Change { old, new } in changes {
            let heights: HashMap<K, f32> = self.rows[old.clone()]
                .iter()
                .map(|row| (row.item.key, row.item.height))
                .collect();
            let rows: Vec<Row<K>> = (old.start..old.start + new)
                .map(|index| {
                    let mut item = item(index);
                    // A row that has changed is probably about as high as before.
                    item.height = *heights.get(&item.key).unwrap_or(&item.height);
                    let is_known = false;
                    Row { item, is_known }
                })
                .collect();
            self.move_anchor(old.start, old.end, &rows);
            self.move_placed(old, &rows);
            self.rows.splice(old.clone(), rows);
        }
        if is_at_start {
            (self.anchor, self.offset, self.share) = (0, self.margins.0, None);
        } else if self.is_end_visible && is_exchange {
            // The rows can be higher than their places were, and the last one stays visible.
            self.goal = Goal::End;
        }
    }

    /// In a panel, rows are exchanged one for one when those arrive that were missing so far. Then the
    /// new ones are where the old ones were.
    fn is_exchange(&self, old: usize, new: usize) -> bool {
        !self.follows && old == new
    }

    /// What's on the screen is still there, but it has other numbers.
    fn move_placed(&mut self, old: &Range<usize>, new: &[Row<K>]) {
        let mut inside = self.placed.iter().filter(|row| old.contains(&row.index));
        let places: HashMap<K, usize> = match inside.next() {
            Some(_) => {
                let keys = new.iter().map(|row| row.item.key);
                keys.zip(old.start..).collect()
            }
            None => HashMap::new(),
        };
        let is_exchange = self.is_exchange(old.len(), new.len());
        let rows = &self.rows;
        self.placed.retain_mut(|row| {
            if row.index >= old.end {
                row.index = row.index - old.end + old.start + new.len();
            } else if row.index >= old.start {
                match places.get(&rows[row.index].item.key) {
                    Some(index) => row.index = *index,
                    None => return is_exchange,
                }
            }
            true
        });
    }

    /// Finds a row that can be the anchor when some rows are replaced. It has to be where it was.
    fn move_anchor(&mut self, start: usize, end: usize, new: &[Row<K>]) {
        if self.anchor < start {
            return;
        }
        if self.anchor >= end {
            self.anchor = self.anchor - end + start + new.len();
            return;
        }
        let still_there = |index: usize| {
            let key = self.rows[index].item.key;
            let place = new.iter().position(|row| row.item.key == key)?;
            Some((index, start + place))
        };
        if self.is_exchange(end - start, new.len()) && still_there(self.anchor).is_none() {
            return;
        }
        let below = (self.anchor..end).find_map(still_there);
        let below = below.or((end < self.rows.len()).then_some((end, start + new.len())));
        let above = || (start..self.anchor).rev().find_map(still_there);
        let first = || start.checked_sub(1).map(|index| (index, index));
        let Some((old, new)) = below.or_else(above).or_else(first) else {
            (self.anchor, self.offset) = (0, self.margins.0);
            return;
        };
        let top = self.expected_top(old);
        // If nothing is left of what was visible, its place is in the middle of the view now.
        self.offset = if top < self.height {
            top
        } else {
            self.height * 0.5
        };
        self.share = self.share.filter(|_| old == self.anchor);
        self.anchor = new;
    }

    /// Where a row is, as far as the heights are right.
    fn expected_top(&self, index: usize) -> f32 {
        let sum = |rows: &[Row<K>]| rows.iter().map(|row| row.item.height).sum::<f32>();
        match index >= self.anchor {
            true => self.offset + sum(&self.rows[self.anchor..index]),
            false => self.offset - sum(&self.rows[index..self.anchor]),
        }
    }

    /// The size of the view. If the width is different, everything has to be measured again.
    pub fn resize(&mut self, width: f32, height: f32) {
        self.height = height;
        if width == self.width {
            return;
        }
        // Text gets higher as it gets narrower.
        let factor = match self.width > 0.0 && width > 0.0 {
            true => (self.width / width).clamp(0.2, 5.0),
            false => 1.0,
        };
        self.width = width;
        self.forget_heights();
        for row in &mut self.rows {
            row.item.height *= factor;
        }
    }

    /// Everything has to be measured again, for example because the text has another size.
    pub fn forget_heights(&mut self) {
        // What's at the top of the view stays there, also in the middle of a row.
        if let Some(anchor) = self.rows.get(self.anchor)
            && self.offset < 0.0
            && self.share.is_none()
        {
            self.share = Some(self.offset / anchor.item.height.max(1.0));
        }
        for row in &mut self.rows {
            row.is_known = false;
        }
    }

    /// Finds out what's visible. `measure` returns the height of a row.
    pub fn lay_out(&mut self, mut measure: impl FnMut(usize) -> f32) -> &[Placed] {
        self.placed.clear();
        self.is_end_visible = true;
        let Some(last) = self.rows.len().checked_sub(1) else {
            return &self.placed;
        };
        let (start, end) = (self.margins.0, self.height - self.margins.1);
        self.anchor = self.anchor.min(last);
        if let Some(share) = self.share.take() {
            self.offset = share * self.know(self.anchor, &mut measure);
        }
        match self.goal {
            Goal::End => {
                self.offset = end - self.know(last, &mut measure);
                self.anchor = last;
            }
            Goal::Reveal(key) => {
                // It can be gone by now.
                if let Some(index) = self.rows.iter().position(|row| row.item.key == key) {
                    let lowest = (end - self.know(index, &mut measure)).max(start);
                    self.offset = self.expected_top(index).clamp(start, lowest);
                    self.anchor = index;
                }
            }
            Goal::Show(key, share) => {
                if let Some(index) = self.rows.iter().position(|row| row.item.key == key) {
                    let above = share * self.know(index, &mut measure);
                    self.offset = self.height * SHOWN - above;
                    self.anchor = index;
                }
            }
            Goal::Open(key, last) => {
                let find = |key| self.rows.iter().position(|row| row.item.key == key);
                if let (Some(index), Some(last)) = (find(key), find(last)) {
                    let most = self.height * OPENED;
                    let mut inside = 0.0;
                    for index in index + 1..=last {
                        if inside >= most {
                            break;
                        }
                        inside += self.know(index, &mut measure);
                    }
                    let inside = inside.min(most);
                    let height = self.know(index, &mut measure);
                    let top = self.expected_top(index);
                    let is_enough = end - top - height >= inside * ENOUGH;
                    self.offset = match is_enough {
                        true => top,
                        false => (end - inside - height).max(start),
                    };
                    self.anchor = index;
                }
            }
            Goal::Stay | Goal::StayOrEnd => {}
        }

        self.fill(&mut measure);
        // Below the last row, there's nothing more to show.
        let bottom = self.placed.last().map(|row| (row.index, row.bottom()));
        if let Some((index, bottom)) = bottom
            && index == last
            && bottom < end
        {
            self.offset += end - bottom;
            self.fill(&mut measure);
        }
        // The same above the first one. This counts more, so a short list starts at the top.
        let top = self.placed.first().map(|row| (row.index, row.top));
        if let Some((0, top)) = top
            && top > start
        {
            self.offset -= top - start;
            self.fill(&mut measure);
        }

        let row = self.placed.last();
        self.is_end_visible = row.is_some_and(|row| {
            let is_last = row.index == last;
            is_last && row.bottom() <= end + TINY
        });
        self.goal = match self.goal {
            _ if !self.follows => Goal::Stay,
            Goal::End => Goal::End,
            Goal::StayOrEnd | Goal::Reveal(_) | Goal::Open(..) if self.is_end_visible => Goal::End,
            _ => Goal::Stay,
        };
        let mut content = self.placed.iter();
        if let Some(row) = content.find(|row| self.rows[row.index].item.is_content) {
            (self.anchor, self.offset) = (row.index, row.top);
        }
        &self.placed
    }

    fn know(&mut self, index: usize, measure: &mut impl FnMut(usize) -> f32) -> f32 {
        let row = &mut self.rows[index];
        if !row.is_known {
            row.item.height = measure(index);
            row.is_known = true;
        }
        row.item.height
    }

    /// Places every row that's visible if the anchor is where it should be.
    fn fill(&mut self, measure: &mut impl FnMut(usize) -> f32) {
        self.placed.clear();
        let last = self.rows.len() - 1;
        // Rows on the way there don't have to be measured.
        while self.anchor < last && self.offset + self.rows[self.anchor].item.height <= 0.0 {
            self.offset += self.rows[self.anchor].item.height;
            self.anchor += 1;
        }
        while self.anchor > 0 && self.offset >= self.height {
            self.anchor -= 1;
            self.offset -= self.rows[self.anchor].item.height;
        }

        let (mut index, mut top) = (self.anchor, self.offset);
        while top > 0.0 && index > 0 {
            index -= 1;
            let height = self.know(index, measure);
            top -= height;
            self.placed.push(Placed { index, top, height });
        }
        self.placed.reverse();
        (index, top) = (self.anchor, self.offset);
        while index <= last && (top < self.height || index == self.anchor) {
            let height = self.know(index, measure);
            self.placed.push(Placed { index, top, height });
            top += height;
            index += 1;
        }
        // Some may have turned out to be too small to be visible.
        let is_visible = |row: &Placed| row.bottom() > 0.0 && row.top < self.height;
        if self.placed.iter().any(is_visible) {
            self.placed.retain(is_visible);
        }
    }

    /// Moves the view. A positive distance shows what's further down.
    pub fn scroll_by(&mut self, distance: f32) {
        if distance == 0.0 || distance > 0.0 && self.is_following() {
            return;
        }
        self.offset -= distance;
        self.share = None;
        self.aim(Goal::StayOrEnd);
    }

    pub fn go_to_end(&mut self) {
        self.aim(Goal::End);
    }

    /// The row at the top of the view, and which share of it is above that. `None` if the view
    /// follows the end.
    pub fn place(&self) -> Option<(usize, f32)> {
        if self.is_following() {
            return None;
        }
        let height = self.rows.get(self.anchor)?.item.height.max(1.0);
        let share = self.share.unwrap_or(self.offset / height);
        Some((self.anchor, (-share).clamp(0.0, 1.0)))
    }

    /// Goes to a place that [`Self::place`] has returned, maybe for another list like this one.
    pub fn go_to_place(&mut self, index: usize, share: f32) {
        (self.anchor, self.offset, self.share) = (index, 0.0, Some(-share));
        self.aim(Goal::StayOrEnd);
    }

    /// Shows this row at the top of the view, if there's enough below it.
    pub fn go_to(&mut self, index: usize) {
        self.anchor = index;
        self.offset = self.margins.0;
        self.share = None;
        self.aim(Goal::StayOrEnd);
    }

    /// Moves the view only as far as it's necessary to show this row.
    pub fn reveal(&mut self, key: K) {
        self.aim(Goal::Reveal(key));
    }

    /// Goes to a place in this row. So much of the row is above that, from 0 to 1. The view stays there,
    /// also if that's at the end.
    pub fn show(&mut self, key: K, share: f32) {
        self.share = None;
        self.aim(Goal::Show(key, share));
    }

    /// Stays here, also if the view has followed the end so far.
    pub fn stay(&mut self) {
        self.aim(Goal::Stay);
    }

    /// The user opens or closes something in this row, for example. So this is the one that has to stay when something
    /// changes, also if the view was following.
    pub fn hold(&mut self, key: K) {
        let mut placed = self.placed.iter();
        let row = placed.find(|placed| self.rows[placed.index].item.key == key);
        if let Some(&Placed { index, top, .. }) = row {
            (self.anchor, self.offset, self.share) = (index, top, None);
        }
        self.aim(Goal::StayOrEnd);
    }

    /// What the user has opened in this row becomes visible, as far as that's necessary. `last` is the last
    /// row of it.
    pub fn open(&mut self, key: K, last: K) {
        self.aim(Goal::Open(key, last));
    }

    /// How high everything is, including the space around it.
    pub fn total(&self) -> f64 {
        self.sum(self.rows.len()) + f64::from(self.margins.0 + self.margins.1)
    }

    /// How much of it is above the view.
    pub fn position(&self) -> f64 {
        let above = self.sum(self.anchor) + f64::from(self.margins.0);
        (above - f64::from(self.offset)).max(0.0)
    }

    /// Moves the view to a place that was calculated from [`Self::total`].
    pub fn set_position(&mut self, position: f64) {
        let mut rest = position - f64::from(self.margins.0);
        let mut index = 0;
        while index + 1 < self.rows.len() && rest >= f64::from(self.rows[index].item.height) {
            rest -= f64::from(self.rows[index].item.height);
            index += 1;
        }
        (self.anchor, self.offset, self.share) = (index, -rest as f32, None);
        self.aim(Goal::StayOrEnd);
    }

    fn sum(&self, end: usize) -> f64 {
        let rows = self.rows[..end.min(self.rows.len())].iter();
        rows.map(|row| f64::from(row.item.height)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::Random;

    /// A list whose rows have real heights that only `measure` knows.
    struct List {
        rows: Vec<(u32, f32)>,
        scroll: Scroll<u32>,
    }

    const TOP: f32 = 10.0;
    const BOTTOM: f32 = 20.0;
    const HEIGHT: f32 = 300.0;

    impl List {
        fn new(heights: &[f32]) -> Self {
            Self::with(Scroll::new((TOP, BOTTOM), 500.0), heights)
        }

        fn with(scroll: Scroll<u32>, heights: &[f32]) -> Self {
            let mut list = Self {
                rows: Vec::new(),
                scroll,
            };
            list.scroll.resize(500.0, HEIGHT);
            let rows: Vec<(u32, f32)> = (1..).zip(heights.iter().copied()).collect();
            list.replace(0..0, &rows);
            list.lay_out();
            list
        }

        fn replace(&mut self, old: std::ops::Range<usize>, new: &[(u32, f32)]) {
            let change = Change {
                old: old.clone(),
                new: new.len(),
            };
            self.rows.splice(old, new.iter().copied());
            // The row 0 stands for others.
            self.scroll.change(&[change], |index| Item {
                key: self.rows[index].0,
                height: 25.0,
                is_content: self.rows[index].0 != 0,
            });
        }

        /// Also checks what always has to be true.
        fn lay_out(&mut self) {
            let rows = &self.rows;
            let placed = self.scroll.lay_out(|index| rows[index].1).to_vec();
            for pair in placed.windows(2) {
                assert_eq!(pair[1].index, pair[0].index + 1);
                assert!((pair[1].top - pair[0].bottom()).abs() < TINY);
            }
            let (Some(first), Some(last)) = (placed.first(), placed.last()) else {
                assert!(self.rows.is_empty());
                return;
            };
            for row in &placed {
                assert_eq!(row.height, self.rows[row.index].1);
            }
            let end = HEIGHT - BOTTOM;
            // Nothing is empty that could be filled.
            assert!(first.top <= TINY || first.index == 0 && first.top <= TOP + TINY);
            let is_last = last.index + 1 == self.rows.len();
            assert!(last.bottom() >= HEIGHT - TINY || is_last);
            let is_short = first.index == 0 && (first.top - TOP).abs() < TINY;
            assert!(last.bottom() >= end - TINY || is_short);
            if self.scroll.is_following() {
                assert!(is_last && last.bottom() <= end + TINY);
            }
        }

        fn top(&self, key: u32) -> Option<f32> {
            let index = self.rows.iter().position(|row| row.0 == key)?;
            Some(self.scroll.find(index)?.top)
        }
    }

    #[test]
    fn a_short_list_is_at_the_top_and_then_follows() {
        let mut list = List::new(&[50.0, 50.0]);
        assert_eq!((list.top(1), list.top(2)), (Some(10.0), Some(60.0)));
        assert!(list.scroll.is_following());
        for key in 3..20 {
            let end = list.rows.len();
            list.replace(end..end, &[(key, 50.0)]);
            list.lay_out();
        }
        assert_eq!(list.top(19), Some(HEIGHT - BOTTOM - 50.0));
        // The last one grows, as text does while it's being written.
        let last = list.rows.len() - 1;
        list.replace(last..last + 1, &[(19, 90.0)]);
        list.lay_out();
        assert_eq!(list.top(19), Some(HEIGHT - BOTTOM - 90.0));
    }

    #[test]
    fn a_panel_starts_at_its_top_and_shows_what_is_new_there() {
        let scroll = Scroll::from_start((TOP, BOTTOM), 500.0);
        let mut list = List::with(scroll, &[40.0; 30]);
        assert_eq!(list.top(1), Some(TOP));
        list.replace(0..0, &[(100, 40.0)]);
        list.lay_out();
        assert_eq!(list.top(100), Some(TOP));

        // Whoever has gone on reads in peace, also at the end.
        list.scroll.scroll_by(60.0);
        list.lay_out();
        let before = list.top(3);
        list.replace(0..0, &[(101, 40.0)]);
        list.lay_out();
        assert_eq!(list.top(3), before);
        list.scroll.go_to_end();
        list.lay_out();
        let before = list.top(30);
        assert!(before.is_some());
        let end = list.rows.len();
        list.replace(end..end, &[(102, 40.0)]);
        list.lay_out();
        assert_eq!(list.top(30), before);
    }

    #[test]
    fn rows_that_were_missing_are_where_their_places_were() {
        let scroll = Scroll::from_start((TOP, BOTTOM), 500.0);
        let mut list = List::with(scroll, &[40.0; 60]);
        list.scroll.scroll_by(900.0);
        list.lay_out();
        let (first, top) = (list.scroll.placed()[0].index, list.scroll.placed()[0].top);
        let new: Vec<(u32, f32)> = (1000..1060).map(|key| (key, 40.0)).collect();
        list.replace(0..60, &new);
        assert_eq!(list.scroll.placed()[0].index, first);
        list.lay_out();
        assert_eq!(
            (list.scroll.placed()[0].index, list.scroll.placed()[0].top),
            (first, top)
        );

        // Whoever has gone to the end is still there, also if the new ones are higher.
        list.scroll.go_to_end();
        list.lay_out();
        let new: Vec<(u32, f32)> = (2000..2060).map(|key| (key, 55.0)).collect();
        list.replace(0..60, &new);
        list.lay_out();
        assert_eq!(list.top(2059), Some(HEIGHT - BOTTOM - 55.0));
    }

    #[test]
    fn nothing_moves_while_somebody_reads() {
        let mut list = List::new(&[40.0; 30]);
        list.scroll.scroll_by(-333.0);
        list.lay_out();
        assert!(!list.scroll.is_following());
        let before = (list.top(18), list.top(20));
        assert!(before.0.is_some() && before.1.is_some());

        // Below, above, and higher than expected.
        list.replace(30..30, &[(100, 500.0)]);
        list.replace(3..5, &[(101, 7.0), (102, 300.0), (103, 60.0)]);
        list.replace(0..0, &[(104, 999.0)]);
        list.lay_out();
        assert_eq!((list.top(18), list.top(20)), before);

        // Even if the first visible row goes away.
        let first = list.scroll.placed()[0].index;
        list.replace(first - 1..first + 2, &[(105, 5.0)]);
        list.lay_out();
        assert_eq!(list.top(20), before.1);
    }

    #[test]
    fn older_rows_dont_push_the_others_down() {
        let mut list = List::new(&[40.0; 30]);
        list.replace(0..0, &[(0, 30.0)]);
        list.scroll.go_to(0);
        list.lay_out();
        assert_eq!((list.top(0), list.top(1)), (Some(10.0), Some(40.0)));
        // They come below the row that stands for them.
        list.replace(1..1, &[(100, 70.0), (101, 90.0)]);
        list.lay_out();
        assert_eq!((list.top(1), list.top(101)), (Some(40.0), Some(-50.0)));
    }

    #[test]
    fn the_view_follows_again_when_the_user_comes_back() {
        let mut list = List::new(&[40.0; 30]);
        list.scroll.scroll_by(5.0);
        assert!(list.scroll.is_following());
        list.scroll.scroll_by(-1.0);
        list.lay_out();
        assert!(!list.scroll.is_following());
        list.replace(30..30, &[(31, 40.0)]);
        list.lay_out();
        assert!(!list.scroll.is_end_visible());
        list.scroll.scroll_by(30.0);
        list.lay_out();
        assert!(!list.scroll.is_following());
        list.scroll.scroll_by(30.0);
        list.lay_out();
        assert!(list.scroll.is_following());

        list.scroll.go_to(3);
        list.lay_out();
        assert_eq!(
            (list.top(4), list.scroll.is_following()),
            (Some(TOP), false)
        );
        list.scroll.go_to_end();
        list.lay_out();
        assert!(list.scroll.is_end_visible());
    }

    #[test]
    fn the_end_alone_doesnt_make_it_follow() {
        let mut list = List::new(&[40.0; 30]);
        list.scroll.scroll_by(-100.0);
        list.lay_out();
        // Everything below goes away, so the end becomes visible without the user.
        list.replace(24..30, &[]);
        list.lay_out();
        assert!(list.scroll.is_end_visible() && !list.scroll.is_following());
    }

    #[test]
    fn what_the_user_opens_stays_where_it_is() {
        let mut list = List::new(&[40.0; 30]);
        let before = list.top(29);
        list.scroll.hold(29);
        list.replace(28..29, &[(29, 40.0), (200, 100.0), (201, 100.0)]);
        list.lay_out();
        assert_eq!(list.top(29), before);
        assert!(!list.scroll.is_following());
        // When it's closed again, the end is where it was, and so the view follows.
        list.scroll.hold(29);
        list.replace(28..31, &[(29, 40.0)]);
        list.lay_out();
        assert_eq!(list.top(29), before);
        assert!(list.scroll.is_following());
    }

    /// Otherwise, a click at the end of the view would look as if nothing had happened.
    #[test]
    fn what_the_user_opens_doesnt_stay_below_the_view() {
        let open = |key: u32, count: u32| {
            let mut list = List::new(&[40.0; 30]);
            let before = list.top(key).unwrap();
            let index = key as usize - 1;
            list.scroll.hold(key);
            let new = (100..100 + count).map(|key| (key, 30.0));
            let new: Vec<(u32, f32)> = [(key, 40.0)].into_iter().chain(new).collect();
            list.replace(index..index + 1, &new);
            list.scroll.open(key, 99 + count);
            list.lay_out();
            (before, list)
        };
        let end = HEIGHT - BOTTOM;
        // All of it becomes visible if it isn't much, and a part of it otherwise.
        let (_, list) = open(30, 2);
        assert_eq!(list.top(101), Some(end - 30.0));
        for key in [30, 29] {
            let (_, list) = open(key, 90);
            assert_eq!(list.top(key), Some(end - 40.0 - HEIGHT * OPENED));
            assert!(!list.scroll.is_following());
        }
        // Here, there's enough to see already.
        for (key, count) in [(29, 2), (27, 90), (26, 90)] {
            let (before, list) = open(key, count);
            assert_eq!(list.top(key), Some(before));
        }
    }

    /// Somebody closes a long group from its middle, with the keyboard, or a reply breaks off
    /// while somebody reads it.
    #[test]
    fn if_all_of_it_disappears_its_surroundings_are_visible() {
        let mut heights = vec![40.0; 8];
        heights.extend([50.0; 100]);
        heights.extend([40.0; 8]);
        let mut list = List::new(&heights);
        list.scroll.go_to(30);
        list.lay_out();
        assert_eq!(list.top(31), Some(TOP));
        list.replace(8..108, &[]);
        list.lay_out();
        // The rows before and after it.
        assert!(list.top(8).is_some_and(|top| top >= 0.0));
        assert!(list.top(109).is_some_and(|top| top + 40.0 <= HEIGHT));

        // If something is left of it, that stays.
        let mut list = List::new(&heights);
        list.scroll.go_to(105);
        list.lay_out();
        let top = list.top(109);
        assert!(top.is_some());
        list.replace(8..108, &[]);
        list.lay_out();
        assert_eq!(list.top(109), top);
    }

    /// Before the first picture, only the share of the row is known.
    #[test]
    fn a_place_in_a_row_that_changes_at_once_is_kept() {
        let mut list = List::new(&[50.0; 40]);
        list.scroll.go_to_place(20, 0.5);
        list.replace(20..21, &[(21, 80.0)]);
        list.lay_out();
        assert_eq!(list.top(21), Some(-40.0));
    }

    #[test]
    fn a_row_is_revealed_with_the_least_movement() {
        let mut list = List::new(&[40.0; 30]);
        let visible = list.top(28);
        list.scroll.reveal(28);
        list.lay_out();
        assert_eq!(list.top(28), visible);
        // Nothing has moved, so the view goes on following.
        assert!(list.scroll.is_following());
        list.scroll.reveal(11);
        list.lay_out();
        assert_eq!(list.top(11), Some(TOP));
        list.scroll.reveal(21);
        // It's another place by the time it's shown.
        list.replace(2..3, &[(100, 40.0), (101, 40.0), (102, 40.0)]);
        list.lay_out();
        assert_eq!(list.top(21), Some(HEIGHT - BOTTOM - 40.0));
        assert!(!list.scroll.is_following());
        list.scroll.reveal(999);
        list.lay_out();
        assert_eq!(list.top(21), Some(HEIGHT - BOTTOM - 40.0));
    }

    #[test]
    fn the_scroll_bar_reaches_both_ends() {
        let mut list = List::new(&[40.0; 200]);
        assert!((list.scroll.total() - list.scroll.position() - f64::from(HEIGHT)).abs() < 1.0);
        list.scroll.set_position(0.0);
        list.lay_out();
        assert_eq!((list.top(1), list.scroll.position()), (Some(TOP), 0.0));
        list.scroll
            .set_position(list.scroll.total() - f64::from(HEIGHT));
        list.lay_out();
        assert!(list.scroll.is_following());
    }

    #[test]
    fn another_width_keeps_the_place() {
        let mut list = List::new(&[100.0; 30]);
        for _ in 0..5 {
            list.scroll.scroll_by(-210.0);
            list.lay_out();
        }
        let first = list.scroll.placed()[0];
        list.scroll.resize(250.0, HEIGHT);
        for row in &mut list.rows {
            row.1 = 200.0;
        }
        list.lay_out();
        let same = list.scroll.placed()[0];
        assert_eq!(same.index, first.index);
        assert_eq!(same.top, first.top * 2.0);
        // Not every row gets higher when it gets narrower.
        list.scroll.resize(125.0, HEIGHT);
        list.lay_out();
        assert_eq!(list.scroll.placed()[0], same);
    }

    /// Whatever is changed and wherever: as long as the user does nothing, a visible row that's
    /// still there stays where it is.
    #[test]
    fn random_changes_dont_move_what_is_visible() {
        let mut random = Random(5);
        for _ in 0..200 {
            let heights: Vec<f32> = (0..60).map(|_| 5.0 + random.below(80) as f32).collect();
            let mut list = List::new(&heights);
            let mut next = 1_000;
            for _ in 0..40 {
                if random.below(3) == 0 {
                    list.scroll.scroll_by(random.below(900) as f32 - 600.0);
                    list.lay_out();
                }
                let was_following = list.scroll.is_following();
                let anchor = list.rows[list.scroll.placed()[0].index].0;
                let before = list.top(anchor).unwrap();

                let start = random.below(list.rows.len());
                let end = (start + random.below(4)).min(list.rows.len());
                let mut new: Vec<(u32, f32)> = Vec::new();
                for (key, _) in &list.rows[start..end] {
                    // Some stay, maybe with another height.
                    if random.below(2) == 0 {
                        new.push((*key, 5.0 + random.below(80) as f32));
                    }
                }
                for _ in 0..random.below(4) {
                    next += 1;
                    let at = random.below(new.len() + 1);
                    new.insert(at, (next, 5.0 + random.below(80) as f32));
                }
                let shown = |list: &List| -> Vec<(u32, f32)> {
                    let placed = list.scroll.placed().iter();
                    placed
                        .map(|row| (list.rows[row.index].0, row.top))
                        .collect()
                };
                let mut screen = shown(&list);
                list.replace(start..end, &new);
                // Until the next layout, that's what's on the screen.
                screen.retain(|(key, _)| list.rows.iter().any(|row| row.0 == *key));
                assert_eq!(shown(&list), screen);
                if list.rows.len() < 20 {
                    break;
                }
                list.lay_out();
                assert_eq!(list.scroll.is_following(), was_following);
                let (Some(after), false) = (list.top(anchor), was_following) else {
                    continue;
                };
                // Only at the ends of the list, there's no other way.
                let placed = list.scroll.placed();
                let is_first = placed[0].index == 0;
                let is_last = placed.last().unwrap().index + 1 == list.rows.len();
                assert!((before - after).abs() < TINY || is_first || is_last);
            }
        }
    }
}
