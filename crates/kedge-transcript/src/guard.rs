//! Keeps the user from allowing something by accident.
//!
//! A question can appear just where somebody is clicking. So its buttons only count after every
//! part of it was on the screen, and after they were at the same place in the window for a while,
//! without a break and without a click on anything else. Each question has a guard of its own, so
//! the next one starts from the beginning, also if it's at the same place. If a question changes,
//! it needs a new guard.

use std::{
    collections::HashMap,
    hash::Hash,
    ops::Range,
    time::{Duration, Instant},
};

/// How long the buttons have to be there before they count.
pub const PAUSE: Duration = Duration::from_millis(900);

/// A smaller difference than this, in pixels, comes from rounding.
const TINY: f32 = 1.5;

/// A row of a question that's on the screen.
#[derive(Clone, Debug)]
pub struct Visible<K> {
    pub row: K,
    pub height: f32,
    /// The part of it that can be seen, from its top.
    pub part: Range<f32>,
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
    seen: HashMap<K, Seen>,
    /// Where the buttons are in the window, and since when.
    place: Option<((f32, f32), Instant)>,
}

/// What somebody has seen of a row.
#[derive(Debug, Default)]
struct Seen {
    height: f32,
    /// They don't touch each other.
    parts: Vec<Range<f32>>,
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
    /// Call this for every picture that the question is in. `buttons` is where the buttons are in
    /// the window, if they're completely visible. `rows` are the rows of the question that are on
    /// the screen.
    pub fn look(
        &mut self,
        buttons: Option<(f32, f32)>,
        rows: impl IntoIterator<Item = Visible<K>>,
        now: Instant,
    ) {
        for Visible { row, height, part } in rows {
            let seen = self.seen.entry(row).or_default();
            if (seen.height - height).abs() > TINY {
                // Its lines are at other places now.
                *seen = Seen {
                    height,
                    parts: Vec::new(),
                };
            }
            seen.add(part);
        }
        let is_near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < TINY && (a.1 - b.1).abs() < TINY;
        self.place = match (buttons, self.place) {
            (Some(place), Some((before, since))) if is_near(place, before) => Some((before, since)),
            (Some(place), _) => Some((place, now)),
            (None, _) => None,
        };
    }

    /// The user has done something else, or there was a picture without the question.
    pub fn look_away(&mut self) {
        self.place = None;
    }

    /// `rows` are all rows of the question.
    pub fn ready(&self, rows: impl IntoIterator<Item = K>, now: Instant) -> Ready {
        let is_seen = |row: K| self.seen.get(&row).is_some_and(Seen::is_complete);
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

impl Seen {
    fn add(&mut self, mut part: Range<f32>) {
        self.parts.retain(|other| {
            let touches = other.start <= part.end + TINY && part.start <= other.end + TINY;
            if touches {
                part = part.start.min(other.start)..part.end.max(other.end);
            }
            !touches
        });
        self.parts.push(part);
    }

    fn is_complete(&self) -> bool {
        let is_all = |part: &Range<f32>| part.start <= TINY && part.end >= self.height - TINY;
        self.parts.iter().any(is_all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [u32; 3] = [1, 2, 3];
    const PLACE: Option<(f32, f32)> = Some((40.0, 100.0));

    fn row(row: u32, part: Range<f32>) -> Visible<u32> {
        Visible {
            row,
            height: 50.0,
            part,
        }
    }

    fn all(rows: &[u32]) -> Vec<Visible<u32>> {
        rows.iter().map(|&it| row(it, 0.0..50.0)).collect()
    }

    #[test]
    fn a_click_only_counts_after_a_pause() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut guard = Guard::default();
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Unseen);
        guard.look(PLACE, all(&ROWS), at(0));
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Soon(PAUSE));
        let rest = PAUSE - Duration::from_millis(400);
        assert_eq!(guard.ready(ROWS, at(400)), Ready::Soon(rest));
        guard.look(Some((40.5, 100.5)), all(&ROWS), at(500));
        assert_eq!(guard.ready(ROWS, at(900)), Ready::Now);

        // They have moved in one direction or the other, so it starts again.
        let mut now = 1_000;
        for place in [Some((40.0, 60.0)), Some((90.0, 60.0)), None] {
            guard.look(place, all(&[1]), at(now));
            assert_eq!(guard.ready(ROWS, at(now)), Ready::Soon(PAUSE));
            assert_eq!(
                guard.ready(ROWS, at(now + 900)) == Ready::Now,
                place.is_some()
            );
            now += 1_000;
        }
        guard.look(PLACE, all(&[]), at(now));
        assert_eq!(guard.ready(ROWS, at(now + 900)), Ready::Now);
        guard.look_away();
        guard.look(PLACE, all(&[]), at(now + 5_000));
        assert_eq!(guard.ready(ROWS, at(now + 5_000)), Ready::Soon(PAUSE));
    }

    #[test]
    fn every_part_of_it_has_to_be_seen() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        let mut look = |rows: Vec<Visible<u32>>| {
            guard.look(PLACE, rows, start);
            guard.ready(ROWS, later)
        };
        assert_eq!(look(all(&[1, 3])), Ready::Unseen);
        // Both ends, but not what's between them.
        assert_eq!(look(vec![row(2, 0.0..15.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 35.0..50.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 20.0..30.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 14.0..21.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 29.0..36.0)]), Ready::Now);
        // In a narrower window, other lines are at these places.
        let higher = Visible {
            height: 80.0,
            ..row(2, 0.0..50.0)
        };
        assert_eq!(look(vec![higher]), Ready::Unseen);
    }
}
