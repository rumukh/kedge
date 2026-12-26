//! What a change did to a file, for the user interface.

use std::{
    fmt::Write,
    time::{Duration, Instant},
};

use similar::{Algorithm, DiffTag, capture_diff_slices_deadline, group_diff_ops};

use crate::text;

/// How many unchanged lines to show around a change.
const CONTEXT: usize = 3;

/// Comparing takes longer the more there is. After this time the result is still right, but it may
/// show more changes than necessary.
const TIME: Duration = Duration::from_millis(200);

/// Nobody reads more than this, and it's all saved with the session.
const LARGEST: usize = 200_000;

pub struct Diff {
    /// In the unified format without file names. `None` if it would be too large.
    pub text: Option<String>,
    pub added: usize,
    pub removed: usize,
}

impl Diff {
    /// Both texts are UTF-8, or nearly so.
    pub fn new(old: &[u8], new: &[u8]) -> Diff {
        // Most changes are small, so leave out what's the same in front and behind. The rest
        // starts at the beginning of a line.
        let same = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let start = start_of_line(old, same, CONTEXT);
        let first_line = text::count_lines(&old[..start]);
        let (old, new) = (&old[start..], &new[start..]);
        let same = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let end = end_of_line(old, old.len() - same, CONTEXT);
        let new_end = new.len() - (old.len() - end);

        let old: Vec<&[u8]> = old[..end].split_inclusive(|byte| *byte == b'\n').collect();
        let new: Vec<&[u8]> = new[..new_end]
            .split_inclusive(|byte| *byte == b'\n')
            .collect();
        let deadline = Instant::now() + TIME;
        let changes = capture_diff_slices_deadline(Algorithm::Patience, &old, &new, Some(deadline));

        let mut diff = Diff {
            text: None,
            added: 0,
            removed: 0,
        };
        let mut text = String::new();
        for group in group_diff_ops(changes, CONTEXT) {
            let (Some(first), Some(last)) = (group.first(), group.last()) else {
                continue;
            };
            let old_lines = first.old_range().start..last.old_range().end;
            let new_lines = first.new_range().start..last.new_range().end;
            let _ = writeln!(
                text,
                "@@ -{} +{} @@",
                position(first_line, &old_lines),
                position(first_line, &new_lines)
            );
            for change in &group {
                let (tag, removed, added) = change.as_tag_tuple();
                if tag == DiffTag::Equal {
                    push(&mut text, ' ', &old[removed]);
                } else {
                    diff.removed += removed.len();
                    diff.added += added.len();
                    push(&mut text, '-', &old[removed]);
                    push(&mut text, '+', &new[added]);
                }
            }
        }
        diff.text = (text.len() <= LARGEST).then_some(text);
        diff
    }
}

fn push(text: &mut String, sign: char, lines: &[&[u8]]) {
    for line in lines {
        text.push(sign);
        let content = line.strip_suffix(b"\n").unwrap_or(line);
        let content = content.strip_suffix(b"\r").unwrap_or(content);
        text.push_str(&String::from_utf8_lossy(content));
        text.push('\n');
        if !line.ends_with(b"\n") {
            text.push_str("\\ No newline at end of file\n");
        }
    }
}

/// The form `first line,number of lines`. An empty range names the line in front of it.
fn position(first_line: usize, lines: &std::ops::Range<usize>) -> String {
    match lines.len() {
        0 => format!("{},0", first_line + lines.start),
        1 => format!("{}", first_line + lines.start + 1),
        length => format!("{},{length}", first_line + lines.start + 1),
    }
}

/// The beginning of the line that `at` is in, or of the one `more` lines before it.
fn start_of_line(text: &[u8], at: usize, more: usize) -> usize {
    memchr::memrchr_iter(b'\n', &text[..at])
        .nth(more)
        .map_or(0, |end| end + 1)
}

/// The end of the line that `at` is in, or of the one `more` lines after it.
fn end_of_line(text: &[u8], at: usize, more: usize) -> usize {
    memchr::memchr_iter(b'\n', &text[at..])
        .nth(more)
        .map_or(text.len(), |end| at + end + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(old: &str, new: &str) -> String {
        Diff::new(old.as_bytes(), new.as_bytes()).text.unwrap()
    }

    #[test]
    fn only_the_surroundings_of_a_change_show_up() {
        let old: String = (1..=100).map(|line| format!("{line}\r\n")).collect();
        let new = old.replace("\n50\r\n", "\nfifty\r\n51 a\r\n");
        assert_eq!(
            diff(&old, &new),
            "@@ -47,7 +47,8 @@\n 47\n 48\n 49\n-50\n+fifty\n+51 a\n 51\n 52\n 53\n"
        );
        let two = new.replace("\n90\r\n", "\n");
        let result = Diff::new(old.as_bytes(), two.as_bytes());
        assert_eq!((result.added, result.removed), (2, 2));
        let text = result.text.unwrap();
        assert!(
            text.ends_with("@@ -87,7 +88,6 @@\n 87\n 88\n 89\n-90\n 91\n 92\n 93\n"),
            "{text}"
        );
    }

    #[test]
    fn the_ends_of_a_file_are_right() {
        assert_eq!(diff("", "a\nb\n"), "@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!(diff("a\n", ""), "@@ -1 +0,0 @@\n-a\n");
        assert_eq!(diff("a\n", "a\n"), "");
        assert_eq!(
            diff("a\nb", "a\nb\n"),
            "@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+b\n"
        );
        // Repeated lines tempt to count some of them twice.
        assert_eq!(diff("a\na\n", "a\na\na\n"), "@@ -1,2 +1,3 @@\n a\n a\n+a\n");
        assert_eq!(diff("x\ny\n", "x\nx\ny\n"), "@@ -1,2 +1,3 @@\n x\n+x\n y\n");
    }

    #[test]
    fn a_huge_change_is_only_counted() {
        let old = "old\n".repeat(100_000);
        let new = "new\n".repeat(100_000);
        let result = Diff::new(old.as_bytes(), new.as_bytes());
        assert!(result.text.is_none());
        assert_eq!((result.added, result.removed), (100_000, 100_000));
    }
}
