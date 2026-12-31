//! Keeps the user from allowing something by accident.
//!
//! A question can appear just where somebody is clicking. So its buttons only count after every
//! part of it was on the screen, and after they were at the same place in the window for a while,
//! without a break and without a click on anything else. Each question has a guard of its own, so
//! the next one starts from the beginning, also if it's at the same place. If something in a
//! question changes, only that has to be seen again.
//!
//! Something can be above a question, such as a dialog. Whoever draws the question doesn't know
//! that yet, so what a picture has shown only counts when the next one looks back at it.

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
    /// The space at its top. There's nothing in there that somebody has to see.
    pub space: f32,
    /// The part of it that can be seen, from its top.
    pub part: Range<f32>,
}

/// Whether the buttons count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ready {
    /// There's something that the user hasn't seen yet.
    #[default]
    Unseen,
    /// If nothing changes for this long, and nothing is above the question.
    Soon(Duration),
    Now,
}

#[derive(Debug)]
pub struct Guard<K> {
    seen: HashMap<K, Seen>,
    /// What was in the last picture.
    shown: Vec<Visible<K>>,
    /// Whether the user was there. Otherwise, nobody knows whether they've seen it.
    is_watched: bool,
    /// Where the buttons are in the window, and since when.
    place: Option<((f32, f32), Instant)>,
}

/// What somebody has seen of a row.
#[derive(Clone, Debug, Default)]
struct Seen {
    height: f32,
    space: f32,
    /// They don't touch each other.
    parts: Vec<Range<f32>>,
}

impl<K> Default for Guard<K> {
    fn default() -> Self {
        Self {
            seen: HashMap::new(),
            shown: Vec::new(),
            is_watched: false,
            place: None,
        }
    }
}

impl<K: Copy + Eq + Hash> Guard<K> {
    /// Call this before each picture. `was_covered` says whether something was above a part of a
    /// row in the last one.
    pub fn look_back(&mut self, was_covered: impl Fn(&Visible<K>) -> bool) {
        let shown = std::mem::take(&mut self.shown);
        for visible in shown.into_iter().filter(|_| self.is_watched) {
            let seen = self.seen.entry(visible.row).or_default();
            if seen.has(&visible) {
                continue;
            }
            if was_covered(&visible) {
                self.place = None;
            } else {
                seen.add(&visible);
            }
        }
    }

    /// Call this for every picture that the question is in. `buttons` is where the buttons are in
    /// the window, if they're completely visible. `rows` are the rows of the question that are on
    /// the screen. If the window is in the background, `is_watched` is false.
    pub fn look(
        &mut self,
        buttons: Option<(f32, f32)>,
        rows: impl IntoIterator<Item = Visible<K>>,
        is_watched: bool,
        now: Instant,
    ) {
        self.shown = rows.into_iter().collect();
        self.is_watched = is_watched;
        let buttons = buttons.filter(|_| is_watched);
        let is_near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < TINY && (a.1 - b.1).abs() < TINY;
        self.place = match (buttons, self.place) {
            (Some(place), Some((before, since))) if is_near(place, before) => Some((before, since)),
            (Some(place), _) => Some((place, now)),
            (None, _) => None,
        };
    }

    /// The user has done something else, or something was above the buttons.
    pub fn look_away(&mut self) {
        self.place = None;
    }

    /// The question has changed. `rows` are those that say something else now, or are new.
    pub fn change(&mut self, rows: impl IntoIterator<Item = K>) {
        for row in rows {
            self.seen.remove(&row);
            self.shown.retain(|visible| visible.row != row);
        }
        self.look_away();
    }

    /// `rows` are all rows of the question.
    pub fn ready(&self, rows: impl IntoIterator<Item = K>, now: Instant) -> Ready {
        let mut is_sure = true;
        for row in rows {
            let mut seen = self.seen.get(&row).cloned().unwrap_or_default();
            if seen.is_complete() {
                continue;
            }
            is_sure = false;
            let shown = self.shown.iter().filter(|visible| visible.row == row);
            shown.for_each(|visible| seen.add(visible));
            if !seen.is_complete() {
                return Ready::Unseen;
            }
        }
        let since = self.place.map(|(_, since)| since);
        let passed = since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        match PAUSE.saturating_sub(passed) {
            Duration::ZERO if is_sure => Ready::Now,
            rest => Ready::Soon(rest),
        }
    }
}

impl Seen {
    fn has(&self, visible: &Visible<impl Sized>) -> bool {
        let part = &visible.part;
        let is_in = |other: &Range<f32>| other.start <= part.start && part.end <= other.end;
        (self.height - visible.height).abs() <= TINY && self.parts.iter().any(is_in)
    }

    fn add(&mut self, visible: &Visible<impl Sized>) {
        if (self.height - visible.height).abs() > TINY {
            // Its lines are at other places now.
            *self = Self {
                height: visible.height,
                space: visible.space,
                parts: Vec::new(),
            };
        }
        let mut part = visible.part.clone();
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
        let (start, end) = (self.space + TINY, self.height - TINY);
        let is_all = |part: &Range<f32>| part.start <= start && part.end >= end;
        self.parts.iter().any(is_all)
    }
}

/// Tells pressing a key from holding it down. GPUI repeats what a key does for as long as it's
/// down, and doesn't say so.
#[derive(Debug, Default)]
pub struct Presses {
    /// The last time, and whether the key was pressed then.
    last: Option<(Instant, bool)>,
}

/// If a key is held down, the first repetition comes after this time at the latest. In Windows,
/// people can choose up to a second, and on a Mac up to 1.8.
const FIRST_REPETITION: Duration = Duration::from_millis(if cfg!(windows) { 1_200 } else { 2_000 });

/// The same for each one after that. On a Mac, the two slowest settings take longer. But with a
/// larger limit, somebody who presses the key once per second would never get through.
const NEXT_REPETITION: Duration = Duration::from_millis(if cfg!(windows) { 500 } else { 1_000 });

impl Presses {
    /// The key has done something. Returns whether somebody has pressed it for that.
    pub fn is_new(&mut self, now: Instant) -> bool {
        let is_new = self.last.is_none_or(|(last, was_new)| {
            let longest = if was_new {
                FIRST_REPETITION
            } else {
                NEXT_REPETITION
            };
            now.saturating_duration_since(last) > longest
        });
        self.last = Some((now, is_new));
        is_new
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
            space: 0.0,
            part,
        }
    }

    fn all(rows: &[u32]) -> Vec<Visible<u32>> {
        rows.iter().map(|&it| row(it, 0.0..50.0)).collect()
    }

    impl Guard<u32> {
        /// Another picture, and nothing was above the last one.
        fn see(&mut self, place: Option<(f32, f32)>, rows: Vec<Visible<u32>>, now: Instant) {
            self.look_back(|_| false);
            self.look(place, rows, true, now);
        }
    }

    #[test]
    fn a_click_only_counts_after_a_pause() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut guard = Guard::default();
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Unseen);
        guard.see(PLACE, all(&ROWS), at(0));
        assert_eq!(guard.ready(ROWS, at(0)), Ready::Soon(PAUSE));
        let rest = PAUSE - Duration::from_millis(400);
        assert_eq!(guard.ready(ROWS, at(400)), Ready::Soon(rest));
        // Nobody has looked back yet.
        assert_eq!(guard.ready(ROWS, at(900)), Ready::Soon(Duration::ZERO));
        guard.see(Some((40.5, 100.5)), all(&ROWS), at(900));
        assert_eq!(guard.ready(ROWS, at(900)), Ready::Now);

        // They have moved in one direction or the other, so it starts again.
        let mut now = 1_000;
        for place in [Some((40.0, 60.0)), Some((90.0, 60.0)), None] {
            guard.see(place, all(&[1]), at(now));
            assert_eq!(guard.ready(ROWS, at(now)), Ready::Soon(PAUSE));
            assert_eq!(
                guard.ready(ROWS, at(now + 900)) == Ready::Now,
                place.is_some()
            );
            now += 1_000;
        }
        guard.see(PLACE, all(&[]), at(now));
        assert_eq!(guard.ready(ROWS, at(now + 900)), Ready::Now);
        guard.look_away();
        guard.see(PLACE, all(&[]), at(now + 5_000));
        assert_eq!(guard.ready(ROWS, at(now + 5_000)), Ready::Soon(PAUSE));
    }

    #[test]
    fn every_part_of_it_has_to_be_seen() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        let mut look = |rows: Vec<Visible<u32>>| {
            guard.see(PLACE, rows, start);
            guard.see(PLACE, Vec::new(), start);
            guard.ready(ROWS, later)
        };
        assert_eq!(look(all(&[1, 3])), Ready::Unseen);
        // Both ends, but not what's between them.
        assert_eq!(look(vec![row(2, 0.0..15.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 35.0..50.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 20.0..30.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 14.0..21.0)]), Ready::Unseen);
        assert_eq!(look(vec![row(2, 29.0..36.0)]), Ready::Now);
        // There's nothing at its top.
        let spaced = |start| Visible {
            space: 8.0,
            height: 60.0,
            ..row(2, start..60.0)
        };
        assert_eq!(look(vec![spaced(12.0)]), Ready::Unseen);
        assert_eq!(look(vec![spaced(7.0)]), Ready::Now);
        // In a narrower window, other lines are at these places.
        let higher = Visible {
            height: 80.0,
            ..row(2, 0.0..50.0)
        };
        assert_eq!(look(vec![higher]), Ready::Unseen);
    }

    /// As long as something is above a part of it, nobody has seen that part.
    #[test]
    fn covered_parts_dont_count() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut guard = Guard::default();
        guard.see(PLACE, all(&ROWS), at(0));
        guard.look_back(|visible| visible.row == 2);
        guard.look(PLACE, all(&[1, 3]), true, at(900));
        assert_eq!(guard.ready(ROWS, at(900)), Ready::Unseen);
        guard.see(PLACE, all(&ROWS), at(1_000));
        guard.look_back(|visible| visible.row == 2);
        guard.look(PLACE, all(&ROWS), true, at(2_000));
        // Now it's free, so it starts from here.
        assert_eq!(guard.ready(ROWS, at(2_000)), Ready::Soon(PAUSE));
        guard.see(PLACE, all(&ROWS), at(2_900));
        assert_eq!(guard.ready(ROWS, at(2_900)), Ready::Now);
        // It has been seen before, so this is all right.
        guard.look_back(|visible| visible.row == 2);
        guard.look(PLACE, all(&ROWS), true, at(3_000));
        assert_eq!(guard.ready(ROWS, at(3_000)), Ready::Now);
    }

    /// Whoever has seen the rest of a question doesn't have to go through all of it again.
    #[test]
    fn only_what_is_different_has_to_be_seen_again() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        guard.see(PLACE, all(&[1, 2]), start);
        // The last picture was about what row 2 has said before.
        guard.see(PLACE, all(&[2, 3]), start);
        guard.change([2, 4]);
        guard.see(PLACE, all(&[3]), later);
        assert_eq!(guard.ready([1, 3], later), Ready::Soon(PAUSE));
        assert_eq!(guard.ready([1, 3], later + PAUSE), Ready::Now);
        for rows in [[1, 2, 3], [1, 3, 4]] {
            assert_eq!(guard.ready(rows, later + PAUSE), Ready::Unseen);
        }
        guard.see(PLACE, all(&[2]), later);
        guard.see(PLACE, Vec::new(), later);
        assert_eq!(guard.ready(ROWS, later + PAUSE), Ready::Now);
    }

    /// Something may be missing in a window in the background, and that's all it can say.
    #[test]
    fn nobody_watches_the_background() {
        let start = Instant::now();
        let later = start + PAUSE * 2;
        let mut guard = Guard::default();
        guard.look(PLACE, all(&[1, 2]), false, start);
        assert_eq!(guard.ready(ROWS, later), Ready::Unseen);
        guard.look(PLACE, all(&ROWS), false, start);
        assert_eq!(guard.ready(ROWS, later), Ready::Soon(PAUSE));
        guard.see(PLACE, all(&[1, 2]), start);
        assert_eq!(guard.ready(ROWS, later), Ready::Unseen);
        guard.see(PLACE, all(&[3]), start);
        guard.see(PLACE, Vec::new(), start);
        assert_eq!(guard.ready(ROWS, later), Ready::Now);
    }

    #[test]
    fn holding_a_key_is_one_press() {
        let start = Instant::now();
        let new = |times: &[u64]| -> Vec<u64> {
            let mut presses = Presses::default();
            let is_new = |time: &&u64| presses.is_new(start + Duration::from_millis(**time));
            times.iter().filter(is_new).copied().collect()
        };
        assert_eq!(new(&[0, 250, 283, 316, 349]), [0]);
        // The slowest that somebody can choose.
        let (first, next) = if cfg!(windows) {
            (1_000, 400)
        } else {
            (1_800, 900)
        };
        assert_eq!(new(&[0, first, first + next, first + 2 * next]), [0]);
        let later = first + 2_100;
        assert_eq!(
            new(&[0, first, first + 33, first + 66, later, later + 2_100]),
            [0, later, later + 2_100]
        );
        // Nobody can say whether the second one is a repetition, but the third one isn't.
        assert_eq!(new(&[0, 700, 2_800]), [0, 2_800]);
    }
}
