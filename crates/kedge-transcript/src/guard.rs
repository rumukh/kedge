//! Keeps the user from allowing something by accident.
//!
//! A question can appear just where somebody is clicking. So its buttons only count after all of
//! it was visible, and after they were at the same place for a while. Each question has a guard
//! of its own, so the next one starts from the beginning, also if it's at the same place.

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

    /// How long it takes until the buttons count. `rows` are all rows of the question. `None` if
    /// there's something that the user hasn't seen yet.
    pub fn wait(&self, rows: impl IntoIterator<Item = K>, now: Instant) -> Option<Duration> {
        let (_, since) = self.place?;
        let is_seen = |row: K| self.seen.get(&row).is_some_and(|row| row.top && row.bottom);
        let has_seen_all = rows.into_iter().all(is_seen);
        has_seen_all.then(|| PAUSE.saturating_sub(now.saturating_duration_since(since)))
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
        assert_eq!(guard.wait(ROWS, at(0)), None);
        guard.look(Some(100.0), all(&ROWS), at(0));
        assert_eq!(guard.wait(ROWS, at(0)), Some(PAUSE));
        let rest = PAUSE - Duration::from_millis(400);
        assert_eq!(guard.wait(ROWS, at(400)), Some(rest));
        guard.look(Some(100.5), all(&ROWS), at(500));
        assert_eq!(guard.wait(ROWS, at(900)), Some(Duration::ZERO));

        // They have moved, so it starts again.
        guard.look(Some(60.0), all(&ROWS), at(1_000));
        assert_eq!(guard.wait(ROWS, at(1_000)), Some(PAUSE));
        guard.look(None, all(&[1]), at(9_000));
        assert_eq!(guard.wait(ROWS, at(9_000)), None);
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
        assert_eq!(guard.wait(ROWS, later), None);
        let half = Visible {
            top: true,
            bottom: false,
        };
        guard.look(None, [all(&[1])[0], (2, half)], start);
        guard.look(Some(100.0), all(&[3]), start);
        assert_eq!(guard.wait(ROWS, later), Some(Duration::ZERO));
    }
}
