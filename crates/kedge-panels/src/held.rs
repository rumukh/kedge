//! Tells a key that somebody holds from one that they press again. GPUI does the same for both, and
//! doesn't say so.

use std::time::{Duration, Instant};

/// If a key is held, it repeats after this time at the latest. In Windows, people can choose up to a
/// second, and on a Mac up to 1.8.
const FIRST_REPETITION: Duration = Duration::from_millis(if cfg!(windows) { 1_200 } else { 2_000 });

#[derive(Debug)]
pub struct Held<K>(Option<(K, Instant)>);

impl<K> Default for Held<K> {
    fn default() -> Self {
        Self(None)
    }
}

impl<K: PartialEq> Held<K> {
    /// This key does something. Returns whether somebody has pressed it for that.
    pub fn is_pressed(&mut self, key: K, now: Instant) -> bool {
        // If nobody has told us that it was released, it isn't stuck for long.
        let is_held = self.0.as_ref().is_some_and(|(held, last)| {
            *held == key && now.saturating_duration_since(*last) < FIRST_REPETITION
        });
        self.0 = Some((key, now));
        !is_held
    }

    /// Somebody has let go of a key.
    pub fn release(&mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_is_held_counts_once() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut held = Held::default();
        assert!(held.is_pressed("a", at(0)));
        assert!(!held.is_pressed("a", at(1_000)));
        assert!(!held.is_pressed("a", at(1_030)));
        held.release();
        assert!(held.is_pressed("a", at(1_060)));
        assert!(held.is_pressed("b", at(1_070)));
        assert!(held.is_pressed("b", at(9_000)));
    }
}
