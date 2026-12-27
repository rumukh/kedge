//! Keeps the user from allowing something by accident.
//!
//! A question can appear just where somebody is clicking. So its buttons only count after all of
//! it was visible, and after they were at the same place for a while. The next question starts
//! from the beginning, also if it's at the same place.

use std::{
    collections::HashSet,
    hash::Hash,
    time::{Duration, Instant},
};

/// How long the buttons have to be there before they count.
pub const PAUSE: Duration = Duration::from_millis(900);

/// A row may move by less than this, in pixels. Rounding can do that.
const SAME_PLACE: f32 = 2.0;

#[derive(Debug)]
pub struct Guard<K> {
    question: Option<K>,
    seen: HashSet<K>,
    /// Where the buttons are, and since when.
    place: Option<(f32, Instant)>,
}

impl<K> Default for Guard<K> {
    fn default() -> Self {
        Self {
            question: None,
            seen: HashSet::new(),
            place: None,
        }
    }
}

impl<K: Copy + Eq + Hash> Guard<K> {
    /// Call this whenever something is drawn. `question` is the row with the buttons, `top` is
    /// where it is, and `rows` are the rows of the question that are visible as a whole. Leave
    /// `top` out while the buttons aren't completely visible.
    pub fn look(
        &mut self,
        question: Option<K>,
        top: Option<f32>,
        rows: impl IntoIterator<Item = K>,
        now: Instant,
    ) {
        if question != self.question {
            *self = Self {
                question,
                ..Self::default()
            };
        }
        self.seen.extend(rows);
        self.place = match (top, self.place) {
            (Some(top), Some((before, since))) if (top - before).abs() < SAME_PLACE => {
                Some((before, since))
            }
            (Some(top), _) => Some((top, now)),
            (None, _) => None,
        };
    }

    /// How long it takes until the buttons of this question count. `rows` are all of its rows.
    /// `None` if there's something that the user hasn't seen yet.
    pub fn wait(
        &self,
        question: K,
        rows: impl IntoIterator<Item = K>,
        now: Instant,
    ) -> Option<Duration> {
        let (_, since) = self.place.filter(|_| self.question == Some(question))?;
        let has_seen_all = rows.into_iter().all(|row| self.seen.contains(&row));
        has_seen_all.then(|| PAUSE.saturating_sub(now.saturating_duration_since(since)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [u32; 3] = [1, 2, 3];

    #[test]
    fn a_click_only_counts_after_a_pause() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut guard = Guard::default();
        assert_eq!(guard.wait(3, ROWS, at(0)), None);
        guard.look(Some(3), Some(100.0), ROWS, at(0));
        assert_eq!(guard.wait(3, ROWS, at(0)), Some(PAUSE));
        assert_eq!(
            guard.wait(3, ROWS, at(400)),
            Some(PAUSE - Duration::from_millis(400))
        );
        guard.look(Some(3), Some(100.5), ROWS, at(500));
        assert_eq!(guard.wait(3, ROWS, at(900)), Some(Duration::ZERO));

        // It has moved, so it starts again.
        guard.look(Some(3), Some(60.0), ROWS, at(1_000));
        assert_eq!(
            guard.wait(3, ROWS, at(1_100)),
            Some(PAUSE - Duration::from_millis(100))
        );
        // Another question at the same place.
        guard.look(Some(4), Some(60.0), [4], at(3_000));
        assert_eq!(guard.wait(4, [4], at(3_000)), Some(PAUSE));
        assert_eq!(guard.wait(3, ROWS, at(9_000)), None);
        guard.look(None, None, [], at(9_000));
        assert_eq!(guard.wait(4, [4], at(9_000)), None);
    }

    #[test]
    fn all_of_it_has_to_be_seen() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        // The start of a long command is above the view.
        guard.look(Some(3), Some(100.0), [2, 3], start);
        assert_eq!(guard.wait(3, ROWS, later), None);
        guard.look(Some(3), None, [1, 2], start);
        assert_eq!(guard.wait(3, ROWS, later), None);
        guard.look(Some(3), Some(100.0), [2, 3], start);
        assert_eq!(guard.wait(3, ROWS, later), Some(Duration::ZERO));
    }
}
