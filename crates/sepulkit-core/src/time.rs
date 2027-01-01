//! Points in time.

use std::{
    ops::Add,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// Milliseconds since 1970, in UTC.
///
/// The agent loop never reads a clock. Whoever drives it passes the time in, usually as
/// `SystemTime::now().into()`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

impl Timestamp {
    /// The time since `earlier`. Zero if the clock was set back in between.
    pub fn since(self, earlier: Timestamp) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }

    /// The day and the minute in UTC, as in `2026-12-03 14:02`.
    pub fn minute(self) -> String {
        let minutes = self.0 / 60_000;
        let (days, minutes) = (minutes / 1_440, minutes % 1_440);
        // A year begins in March here, so that its last day is the one that isn't always there. Then each period of
        // 400 years has the same days.
        let days = days + 719_468;
        let (period, day) = (days / 146_097, days % 146_097);
        let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let (year, month) = match month {
            0..10 => (year, month + 3),
            _ => (year + 1, month - 9),
        };
        let year = year + 400 * period;
        let (hour, minute) = (minutes / 60, minutes % 60);
        format!("{year}-{month:02}-{day:02} {hour:02}:{minute:02}")
    }
}

/// How long something is, for people and for models: `2.7 s`, `2:36 min` or `1:02:10 h`.
pub fn length(duration: Duration) -> String {
    let tenths = (duration.as_millis() + 50) / 100;
    if tenths < 600 {
        return format!("{}.{} s", tenths / 10, tenths % 10);
    }
    let seconds = (duration.as_millis() + 500) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02} min"),
        _ => format!("{hours}:{minutes:02}:{seconds:02} h"),
    }
}

impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        let since_1970 = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        Self(since_1970.as_millis() as u64)
    }
}

impl Add<Duration> for Timestamp {
    type Output = Timestamp;

    fn add(self, duration: Duration) -> Timestamp {
        let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        Timestamp(self.0.saturating_add(millis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_minute_has_its_day() {
        for (seconds, expected) in [
            (0, "1970-01-01 00:00"),
            (951_782_399, "2000-02-28 23:59"),
            (951_782_400, "2000-02-29 00:00"),
            (951_868_800, "2000-03-01 00:00"),
            (1_796_306_579, "2026-12-03 14:02"),
            (1_798_761_599, "2026-12-31 23:59"),
            (1_798_761_600, "2027-01-01 00:00"),
            (4_107_542_400, "2100-03-01 00:00"),
        ] {
            let time = Timestamp(seconds * 1_000 + 999);
            assert_eq!(time.minute(), expected, "{seconds}");
        }
    }

    #[test]
    fn a_length_is_easy_to_read() {
        for (millis, expected) in [
            (0, "0.0 s"),
            (2_749, "2.7 s"),
            (59_949, "59.9 s"),
            (59_950, "1:00 min"),
            (156_400, "2:36 min"),
            (3_599_500, "1:00:00 h"),
            (3_730_000, "1:02:10 h"),
        ] {
            assert_eq!(length(Duration::from_millis(millis)), expected, "{millis}");
        }
    }
}
