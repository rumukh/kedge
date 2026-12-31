//! `workspace.yaml`, the small file that says what a session is about.

use std::collections::BTreeMap;

/// The entries of the file, with everything as text.
///
/// This isn't a YAML parser. The file is a plain list of names and values, and only the title is
/// ever more than a word. A mistake in one of them doesn't spoil the others.
pub(crate) fn parse(text: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    while let Some(line) = lines.next() {
        let Some((name, value)) = entry(line) else {
            continue;
        };
        let mut more = Vec::new();
        while let Some(next) = lines.next_if(|line| entry(line).is_none()) {
            more.push(next.trim());
        }
        entries.insert(name.to_owned(), read_value(value.trim(), &more));
    }
    entries
}

/// Something like `name: value`, without spaces before it.
fn entry(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once(':')?;
    let is_name = !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    let is_entry = value.is_empty() || value.starts_with(' ');
    (is_name && is_entry).then_some((name, value))
}

fn read_value(first: &str, more: &[&str]) -> String {
    let is_block = first.starts_with(['|', '>']);
    if is_block {
        let is_folded = first.starts_with('>');
        return more
            .join(if is_folded { " " } else { "\n" })
            .trim()
            .to_owned();
    }
    let mut value = first.to_owned();
    for line in more.iter().filter(|line| !line.is_empty()) {
        value.push(' ');
        value.push_str(line);
    }
    let value = value.trim();
    let inside = |quote| value.strip_prefix(quote)?.strip_suffix(quote);
    if let Some(text) = inside('\'') {
        return text.replace("''", "'");
    }
    if let Some(text) = inside('"') {
        // Close enough: JSON has the escapes that matter.
        return serde_json::from_str(value).unwrap_or_else(|_| text.to_owned());
    }
    match value {
        "null" | "~" => String::new(),
        value => value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_in_all_styles() {
        let entries = parse(
            "id: 1-2\r\ncwd: C:\\work\\my app\nname: 'It''s: done'\nbranch: \"a\\\"\\u00e9\"\n\
             plain: one\n  two\nblock: |-\n  first: a\n\n  second\nfolded: >\n  a\n  b\nempty:\n\
             nothing: null\ntime: 2026-01-01T00:00:00.000Z\nlast: true",
        );
        let expected = [
            ("block", "first: a\n\nsecond"),
            ("branch", "a\"é"),
            ("cwd", r"C:\work\my app"),
            ("empty", ""),
            ("folded", "a b"),
            ("id", "1-2"),
            ("last", "true"),
            ("name", "It's: done"),
            ("nothing", ""),
            ("plain", "one two"),
            ("time", "2026-01-01T00:00:00.000Z"),
        ];
        let entries: Vec<_> = entries
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        assert_eq!(entries, expected);
        assert!(parse("nonsense\n- a\n: b\n").is_empty());
    }
}
