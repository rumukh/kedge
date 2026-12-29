//! For logs: something that happens again and again is only worth a line now and then.

use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

/// After so long without it, it's something new.
const LATELY: Duration = Duration::from_secs(10 * 60);

/// Counts how often each thing has happened lately.
pub struct Often<What>(Mutex<BTreeMap<What, (u64, Instant)>>);

impl<What: Ord> Often<What> {
    pub const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// It has happened once more. Returns how often by now if that's worth a line: the first time,
    /// the second, the fourth, and so on. So a million times are twenty lines.
    pub fn note(&self, what: What) -> Option<u64> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let (count, last) = all.entry(what).or_insert((0, now));
        if now.duration_since(*last) > LATELY {
            *count = 0;
        }
        *count += 1;
        *last = now;
        count.is_power_of_two().then_some(*count)
    }
}

impl<What: Ord> Default for Often<What> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_doesnt_get_full_of_the_same_thing() {
        let often = Often::new();
        let told: Vec<u64> = (0..1_000).filter_map(|_| often.note("a")).collect();
        assert_eq!(told, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512]);
        assert_eq!(often.note("b"), Some(1), "that's something else");
    }
}
