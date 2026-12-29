//! Slows a client down when one connection after the other breaks.

use std::time::{Duration, Instant};

use tokio::time::sleep_until;

/// A connection that has worked for this long was a good one.
const LASTING: Duration = Duration::from_secs(10);

/// The first pause. It doubles each time.
const SHORTEST: Duration = Duration::from_millis(50);

/// This has to stay well below the time after which people should be able to go on when an outage is
/// over, because nobody knows whether the next connection lasts.
const LONGEST: Duration = Duration::from_secs(1);

/// Without this, a client and its host can be busy with nothing but new connections, thousands of
/// them in a second. Each time, everything is sent again that has no answer yet.
pub(super) struct Brake {
    /// How many connections in a row haven't lasted.
    short_ones: u32,
    /// The next one has to wait until then.
    until: Instant,
}

impl Brake {
    pub fn new() -> Self {
        Self {
            short_ones: 0,
            until: Instant::now(),
        }
    }

    /// A connection has just broken that had worked for so long.
    pub fn note_end(&mut self, lasted: Duration) {
        self.short_ones = match lasted < LASTING {
            true => self.short_ones.saturating_add(1),
            false => 0,
        };
        let pause = self.pause();
        self.until = Instant::now() + pause;
        if !pause.is_zero() {
            let count = self.short_ones;
            tracing::info!(?lasted, count, ?pause, "a connection hasn't lasted");
        }
    }

    fn pause(&self) -> Duration {
        match self.short_ones {
            0 => Duration::ZERO,
            count => (SHORTEST * 2_u32.pow((count - 1).min(10))).min(LONGEST),
        }
    }

    /// Nothing is lost if this is dropped before it's done.
    pub async fn wait(&self) {
        sleep_until(self.until.into()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_those_wait_whose_connections_break_again_and_again() {
        let mut brake = Brake::new();
        let mut pause = |lasted| {
            brake.note_end(lasted);
            brake.pause().as_millis()
        };
        let soon = Duration::from_millis(3);
        assert_eq!(pause(LASTING), 0);
        let pauses: Vec<_> = (0..7).map(|_| pause(soon)).collect();
        assert_eq!(pauses, [50, 100, 200, 400, 800, 1_000, 1_000]);
        assert_eq!(pause(LASTING * 100), 0, "this one was good");
        assert_eq!(pause(soon), 50);
    }
}
