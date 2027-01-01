//! Words for numbers.

use jiff::{Timestamp, tz::TimeZone};
pub use sepulkit_link::extension::grouped;
pub use sepulkit_text::size;

/// How long something took, in milliseconds.
pub fn duration(millis: i64) -> String {
    let seconds = millis.max(0) / 1_000;
    match seconds {
        // A tenth of a second is only worth knowing if it's short.
        0..10 => match millis.max(0) / 100 % 10 {
            0 => format!("{seconds} s"),
            tenths => format!("{seconds}.{tenths} s"),
        },
        10..60 => format!("{seconds} s"),
        60..3_600 => match seconds % 60 {
            0 => format!("{} min", seconds / 60),
            rest => format!("{} min {rest} s", seconds / 60),
        },
        _ => format!("{} h {} min", seconds / 3_600, seconds / 60 % 60),
    }
}

/// The same for something that isn't over, so it only has whole seconds.
pub fn elapsed(since: Timestamp, now: Timestamp) -> String {
    let millis = now.as_millisecond() - since.as_millisecond();
    duration(millis.max(0) / 1_000 * 1_000)
}

/// `1 line`, `2,000 lines`
pub fn count(number: usize, one: &str, many: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        _ => format!("{} {many}", grouped(number)),
    }
}

/// How many lines are new, and how many are gone: `+12 −3`. A hyphen would be too short beside the plus.
pub fn changed(added: usize, removed: usize) -> String {
    format!("+{} −{}", grouped(added), grouped(removed))
}

/// When something was, as short as it can be said today.
pub fn time(at: Timestamp, now: Timestamp, zone: &TimeZone) -> String {
    let (at, now) = (at.to_zoned(zone.clone()), now.to_zoned(zone.clone()));
    let format = if at.date() == now.date() {
        "%H:%M"
    } else if at.year() == now.year() {
        "%-d %b, %H:%M"
    } else {
        "%-d %b %Y, %H:%M"
    };
    at.strftime(format).to_string()
}

#[cfg(test)]
mod tests {
    use sepulkit_link::extension::Cost;

    use super::*;

    #[test]
    fn times_are_easy_to_read() {
        for (millis, shown) in [
            (-5, "0 s"),
            (40, "0 s"),
            (400, "0.4 s"),
            (2_000, "2 s"),
            (2_450, "2.4 s"),
            (59_999, "59 s"),
            (60_000, "1 min"),
            (65_000, "1 min 5 s"),
            (7_260_000, "2 h 1 min"),
        ] {
            assert_eq!(duration(millis), shown);
        }
        let now: Timestamp = "2026-12-28T18:30:00Z".parse().unwrap();
        let zone = TimeZone::fixed(jiff::tz::offset(2));
        for (at, shown) in [
            ("2026-12-28T05:05:00Z", "07:05"),
            // It's another day there already.
            ("2026-12-27T21:59:00Z", "27 Dec, 23:59"),
            ("2025-03-02T10:00:00Z", "2 Mar 2025, 12:00"),
        ] {
            assert_eq!(time(at.parse().unwrap(), now, &zone), shown);
        }
        let before = "2026-12-28T18:28:29.5Z".parse().unwrap();
        assert_eq!(elapsed(before, now), "1 min 30 s");
        assert_eq!(elapsed(now, before), "0 s");
    }

    #[test]
    fn amounts_are_short() {
        let cost = |nanos, is_estimate| {
            let cost = Cost {
                nanos,
                unit: "copilot_ai_credit".into(),
                is_estimate,
            };
            cost.words()
        };
        let credits = |nanos| cost(nanos, false);
        for (nanos, shown) in [
            (0, "0 credits"),
            (1_000, "less than 0.01 credits"),
            (1_000_000_000, "1 credit"),
            (1_296_000_000, "1.3 credits"),
            (450_000_000, "0.45 credits"),
            (120_400_000_000, "120 credits"),
            (15_400_000_000_000, "15,400 credits"),
        ] {
            assert_eq!(credits(nanos), shown);
        }
        assert_eq!(cost(1_296_000_000, true), "about 1.3 credits");
        assert_eq!(count(1, "line", "lines"), "1 line");
        assert_eq!(count(1_234_567, "line", "lines"), "1,234,567 lines");
        assert_eq!(size(999), "999 bytes");
        assert_eq!(size(12_345), "12 KB");
        assert_eq!(size(1_250_000), "1.2 MB");
    }
}
