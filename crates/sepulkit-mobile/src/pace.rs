//! Shows something that changes all the time only so often.

use std::time::{Duration, Instant};

/// Something that Kotlin should hear about, but not more often than it can be seen.
#[derive(Debug)]
pub struct Pace {
    pause: Duration,
    is_new: bool,
    last: Option<Instant>,
}

impl Pace {
    pub fn new(pause: Duration) -> Self {
        Self {
            pause,
            is_new: false,
            last: None,
        }
    }

    pub fn set_pause(&mut self, pause: Duration) {
        self.pause = pause;
    }

    /// There's something new.
    pub fn note(&mut self) {
        self.is_new = true;
    }

    /// When it should be shown. The first time, that's at once.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        let due = self.last.map_or(now, |last| last + self.pause);
        self.is_new.then_some(due)
    }

    /// Whether it has to be shown now. Then it isn't new any more.
    pub fn take(&mut self, now: Instant) -> bool {
        let is_due = self.due(now).is_some_and(|due| due <= now);
        if is_due {
            (self.is_new, self.last) = (false, Some(now));
        }
        is_due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_news_comes_at_once_and_the_next_ones_together() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut pace = Pace::new(Duration::from_millis(50));
        assert!(!pace.take(at(0)), "there's nothing yet");
        pace.note();
        assert!(pace.take(at(0)));
        pace.note();
        assert_eq!(pace.due(at(10)), Some(at(50)));
        pace.note();
        assert!(!pace.take(at(49)));
        assert!(pace.take(at(50)));
        assert_eq!(pace.due(at(60)), None);
    }
}
