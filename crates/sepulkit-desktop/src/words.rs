//! Words for the window. What the transcript needs, too, is in [`sepulkit_transcript::words`].

use std::{io, path::Path};

use jiff::{Timestamp, Zoned};

/// Since when something is the case, for a sentence: `14:05`, or `Mon 14:05`.
pub fn since(at: Timestamp, now: &Zoned) -> String {
    let at = at.to_zoned(now.time_zone().clone());
    let days = at.date().until(now.date()).map_or(0, |it| it.get_days());
    let format = match days {
        ..=0 => "%H:%M",
        1..7 => "%a %H:%M",
        _ => "%-d %b",
    };
    at.strftime(format).to_string()
}

/// How long ago something was, for a list where there's little room.
pub fn age(at: Timestamp, now: &Zoned) -> String {
    let seconds = now.timestamp().as_second() - at.as_second();
    let at = at.to_zoned(now.time_zone().clone());
    match seconds {
        ..60 => "now".into(),
        60..3_600 => format!("{} min", seconds / 60),
        3_600..86_400 => format!("{} h", seconds / 3_600),
        86_400..604_800 => at.strftime("%a").to_string(),
        _ if at.year() == now.year() => at.strftime("%-d %b").to_string(),
        _ => at.strftime("%b %Y").to_string(),
    }
}

/// The part of the list that something from this day belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Period {
    Today,
    Yesterday,
    Week,
    Month,
    Older,
}

impl Period {
    pub fn of(at: Timestamp, now: &Zoned) -> Self {
        let day = at.to_zoned(now.time_zone().clone()).date();
        let days = day.until(now.date()).map_or(0, |span| span.get_days());
        match days {
            ..=0 => Self::Today,
            1 => Self::Yesterday,
            2..=7 => Self::Week,
            8..=30 => Self::Month,
            _ => Self::Older,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Week => "Last 7 days",
            Self::Month => "Last 30 days",
            Self::Older => "Older",
        }
    }
}

/// `82k` or `1.2M`, for tokens.
pub fn tokens(count: u64) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..999_500 => format!("{}k", (count + 500) / 1_000),
        _ => format!("{:.1}M", count as f64 / 1e6).replace(".0M", "M"),
    }
}

/// `340 KB` or `1.2 MB`, for a file.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} bytes"),
        1_000..999_500 => format!("{} KB", (bytes + 500) / 1_000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// Leaves out folders in the middle of a long path. What's at its end says the most.
pub fn short_path(path: String, most: usize) -> String {
    let is_separator = |it: char| it == '/' || it == '\\';
    if path.chars().count() <= most {
        return path;
    }
    let Some(first) = path.find(is_separator) else {
        return path;
    };
    let (start, rest) = path.split_at(first + 1);
    let mut shortest = None;
    for (at, _) in rest.match_indices(is_separator) {
        let short = format!("{start}…{}", &rest[at..]);
        let fits = short.chars().count() <= most;
        shortest = Some(short);
        if fits {
            break;
        }
    }
    shortest.unwrap_or(path)
}

/// The last part of a path on this computer.
pub fn file(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The first line that says something, without what makes Markdown look good. It's cut off after so
/// many characters.
pub fn first_line(text: &str, most: usize) -> String {
    let mut lines = text.lines().map(|line| {
        // A single line can have megabytes.
        let end = line
            .char_indices()
            .nth(4 * most)
            .map_or(line.len(), |(end, _)| end);
        let line = &line[..end];
        let line = line.trim_start_matches(|it: char| it.is_whitespace() || "#>*-`".contains(it));
        line.replace("**", "")
            .replace('`', "")
            .trim_end()
            .to_owned()
    });
    let line = lines.find(|line| !line.is_empty()).unwrap_or_default();
    match line.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

/// The first letter of a sentence is a large one.
pub fn at_the_start(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

/// Ends it like a sentence, if it doesn't already.
pub fn sentence(text: &str) -> String {
    let text = text.trim_end();
    match text.ends_with(['.', '!', '?', '…']) {
        true => text.to_owned(),
        false => format!("{text}."),
    }
}

/// With the quotation marks that the window has: `“Nightly”`, and not `"Nightly"`. Code between backticks
/// stays as it is.
pub fn curly(text: &str) -> String {
    let (mut is_code, mut is_open) = (false, false);
    let letters = text.chars().map(|letter| {
        is_code ^= letter == '`';
        if letter != '"' || is_code {
            return letter;
        }
        is_open = !is_open;
        if is_open { '“' } else { '”' }
    });
    letters.collect()
}

/// What the system says about a problem, as a sentence and without its number.
pub fn problem(error: &io::Error) -> String {
    let text = error.to_string();
    let text = text.split(" (os error ").next().unwrap_or_default();
    format!("{}.", text.trim_end_matches('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_is_a_sentence() {
        let full = io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
        let text = problem(&full);
        assert!(text.ends_with('.') && !text.contains('('), "{text}");
        assert_eq!(problem(&io::Error::other("no")), "no.");
    }

    #[test]
    fn quotation_marks_are_those_of_the_window() {
        let text = r#""Look" shares the limit of "Nightly". Change that with `--limit "5"`."#;
        let expected = r#"“Look” shares the limit of “Nightly”. Change that with `--limit "5"`."#;
        assert_eq!(curly(text), expected);
    }

    fn now() -> Zoned {
        "2026-06-10T15:00:00+02:00[Europe/Berlin]".parse().unwrap()
    }

    #[test]
    fn an_age_is_short() {
        for (at, shown) in [
            ("2026-06-10T13:00:30Z", "now"),
            ("2026-06-10T12:59:30Z", "now"),
            ("2026-06-10T12:48:00Z", "12 min"),
            ("2026-06-10T10:00:00Z", "3 h"),
            ("2026-06-08T10:00:00Z", "Mon"),
            ("2026-03-02T10:00:00Z", "2 Mar"),
            ("2025-12-31T10:00:00Z", "Dec 2025"),
        ] {
            assert_eq!(age(at.parse().unwrap(), &now()), shown);
        }
    }

    #[test]
    fn a_time_says_which_day_it_was() {
        for (at, shown) in [
            ("2026-06-10T12:05:00Z", "14:05"),
            ("2026-06-09T12:05:00Z", "Tue 14:05"),
            ("2026-06-01T12:05:00Z", "1 Jun"),
        ] {
            assert_eq!(since(at.parse().unwrap(), &now()), shown);
        }
    }

    #[test]
    fn days_change_at_midnight_where_the_user_is() {
        for (at, period) in [
            ("2026-06-10T18:00:00Z", Period::Today),
            // It's already the 10th in Berlin.
            ("2026-06-09T22:30:00Z", Period::Today),
            ("2026-06-09T21:30:00Z", Period::Yesterday),
            ("2026-06-03T10:00:00Z", Period::Week),
            ("2026-06-02T10:00:00Z", Period::Month),
            ("2026-05-11T10:00:00Z", Period::Month),
            ("2026-05-10T10:00:00Z", Period::Older),
            ("2024-01-01T10:00:00Z", Period::Older),
        ] {
            assert_eq!(Period::of(at.parse().unwrap(), &now()), period, "{at}");
        }
    }

    #[test]
    fn numbers_and_lines_are_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(82_400), "82k");
        assert_eq!(tokens(999_900), "1M");
        assert_eq!(tokens(1_250_000), "1.2M");
        assert_eq!(
            first_line("\n## **Done:** `x` works\nmore", 80),
            "Done: x works"
        );
        assert_eq!(first_line("- one two three", 7), "one two…");
        assert_eq!(first_line("```\n", 7), "");
    }

    #[test]
    fn a_long_path_loses_its_middle() {
        for (long, short) in [
            (r"~\work\sepulkit", r"~\work\sepulkit"),
            (r"~\work\clients\b\c\sepulkit", r"~\…\b\c\sepulkit"),
            ("/home/me/work/code/sepulkit", "/…/code/sepulkit"),
            (
                r"C:\a\a-very-long-name-that-says-a-lot",
                r"C:\…\a-very-long-name-that-says-a-lot",
            ),
            (
                r"C:\a-very-long-name-that-says-a-lot",
                r"C:\a-very-long-name-that-says-a-lot",
            ),
        ] {
            assert_eq!(short_path(long.into(), 18), short);
        }
    }
}
