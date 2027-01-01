//! Somebody can set the clock of the computer back, and then the times say nothing about what came first.

use sepulkit_core::time::Timestamp;

/// Computers correct their clock by a second or two now and then. If it's more than that, somebody has set it. In
/// milliseconds.
const SET_BACK: u64 = 2_000;

/// Tells the time of what happens in a session. If the clock of the computer is set back, this one goes on from where it
/// was. So whatever happens later also has a later time. Only the files don't know about that.
///
/// It has to be asked in the order in which things happen. Others may hear of them in another one.
#[derive(Debug, Default)]
pub struct Clock {
    latest: Timestamp,
    /// So much it's ahead of the computer.
    ahead: u64,
}

impl Clock {
    /// `now` is what the computer says.
    pub fn at(&mut self, now: Timestamp) -> Timestamp {
        let behind = self.latest.0.saturating_sub(now.0 + self.ahead);
        if behind > SET_BACK {
            self.ahead += behind;
        }
        self.latest = self.latest.max(Timestamp(now.0 + self.ahead));
        self.latest
    }

    pub fn was_set_back(&self) -> bool {
        self.ahead > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_never_goes_back() {
        let mut clock = Clock::default();
        let mut at = |now| (clock.at(Timestamp(now)).0, clock.was_set_back());
        assert_eq!(at(100_000), (100_000, false));
        // The computer has corrected it.
        assert_eq!(at(98_500), (100_000, false));
        assert_eq!(at(100_500), (100_500, false));
        // Somebody has set it.
        assert_eq!(at(50_000), (100_500, true));
        assert_eq!(at(50_010), (100_510, true));
        assert_eq!(at(10_000), (100_510, true));
        assert_eq!(at(10_001), (100_511, true));
        // And now it's right again.
        assert_eq!(at(200_000), (290_510, true));
    }
}
