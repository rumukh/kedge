//! Keeps the user from allowing something by accident.
//!
//! A question can appear just where somebody is clicking. So its buttons only count after all of
//! it was visible, and after they were at the same place for a while. Each question has a guard
//! of its own, so the next one starts from the beginning, also if it's at the same place. If a
//! question changes, it needs a new guard.

use std::{
    collections::HashMap,
    hash::Hash,
    time::{Duration, Instant},
};

/// How long the buttons have to be there before they count.
pub const PAUSE: Duration = Duration::from_millis(900);

/// They may move by less than this, in pixels. Rounding can do that.
const SAME_PLACE: f32 = 2.0;

/// The part of a row that's visible.
#[derive(Clone, Copy, Debug)]
pub struct Visible {
    pub top: bool,
    pub bottom: bool,
}

/// Whether the buttons count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ready {
    /// There's something that the user hasn't seen yet.
    #[default]
    Unseen,
    /// If nothing changes for this long.
    Soon(Duration),
    Now,
}

#[derive(Debug)]
pub struct Guard<K> {
    /// A row can be higher than the window, so its ends count one by one.
    seen: HashMap<K, Visible>,
    /// Where the buttons are, and since when.
    place: Option<(f32, Instant)>,
}

impl<K> Default for Guard<K> {
    fn default() -> Self {
        Self {
            seen: HashMap::new(),
            place: None,
        }
    }
}

impl<K: Eq + Hash> Guard<K> {
    /// Call this whenever something is drawn. `buttons` is where the buttons are, if they're
    /// completely visible, and `rows` are the rows of the question that are visible in part.
    pub fn look(
        &mut self,
        buttons: Option<f32>,
        rows: impl IntoIterator<Item = (K, Visible)>,
        now: Instant,
    ) {
        for (row, visible) in rows {
            let seen = self.seen.entry(row).or_insert(visible);
            seen.top |= visible.top;
            seen.bottom |= visible.bottom;
        }
        self.place = match (buttons, self.place) {
            (Some(top), Some((before, since))) if (top - before).abs() < SAME_PLACE => {
                Some((before, since))
            }
            (Some(top), _) => Some((top, now)),
            (None, _) => None,
        };
    }

    /// The user doesn't look at the window any more.
    pub fn look_away(&mut self) {
        self.place = None;
    }

    /// `rows` are all rows of the question.
    pub fn ready(&self, rows: impl IntoIterator<Item = K>, now: Instant) -> Ready {
        let is_seen = |row: K| self.seen.get(&row).is_some_and(|row| row.top && row.bottom);
        if !rows.into_iter().all(is_seen) {
            return Ready::Unseen;
        }
        let Some((_, since)) = self.place else {
            return Ready::Soon(PAUSE);
        };
        match PAUSE.saturating_sub(now.saturating_duration_since(since)) {
            Duration::ZERO => Ready::Now,
            rest => Ready::Soon(rest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [u32; 3] = [1, 2, 3];

    fn all(rows: &[u32]) -> Vec<(u32, Visible)> {
        let visible = Visible {
            top: true,
            bottom: true,
        };
        rows.iter().map(|row| (*row, visible)).collect()
    }

    #[test]
    fn a_click_only_counts_after_a_pause() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut guard = Guard::default();
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Unseen);
        guard.look(Some(100.0), all(&ROWS), at(0));
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Soon(PAUSE));
        let rest = PAUSE - Duration::from_millis(400);
        assert_eq!(guard.ready(ROWS, at(400)), Ready::Soon(rest));
        guard.look(Some(100.5), all(&ROWS), at(500));
        assert_eq!(guard.ready(ROWS, at(900)), Ready::Now);

        // They have moved, so it starts again.
        guard.look(Some(60.0), all(&ROWS), at(1_000));
        assert_eq!(guard.ready(ROWS, at(1_000)), Ready::Soon(PAUSE));
        guard.look(None, all(&[1]), at(9_000));
        assert_eq!(guard.ready(ROWS, at(9_000)), Ready::Soon(PAUSE));
        guard.look(Some(60.0), all(&ROWS), at(9_000));
        assert_eq!(guard.ready(ROWS, at(9_900)), Ready::Now);
        guard.look_away();
        guard.look(Some(60.0), all(&ROWS), at(20_000));
        assert_eq!(guard.ready(ROWS, at(20_000)), Ready::Soon(PAUSE));
    }

    #[test]
    fn all_of_it_has_to_be_seen() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        // The start of a long command is above the view.
        let half = Visible {
            top: false,
            bottom: true,
        };
        guard.look(Some(100.0), [(2, half), all(&[3])[0]], start);
        assert_eq!(guard.ready(ROWS, later), Ready::Unseen);
        let half = Visible {
            top: true,
            bottom: false,
        };
        guard.look(None, [all(&[1])[0], (2, half)], start);
        guard.look(Some(100.0), all(&[3]), start);
        assert_eq!(guard.ready(ROWS, later), Ready::Now);
    }
}
