//! The front matter of a `SKILL.md`: some lines of YAML between two lines of dashes.
//!
//! This isn't a YAML parser, and on purpose. Only texts at the top level matter here. And many of
//! these files aren't quite valid, mostly because a text without quotes has a colon in it. Other
//! agents accept that, so whatever isn't valid counts as plain text here.

use std::str::Chars;

/// The names of the entries, and the lines that belong to each.
pub struct FrontMatter<'a>(Vec<(&'a str, Vec<&'a str>)>);

impl<'a> FrontMatter<'a> {
    /// `None` if the file doesn't start with one, or if it never ends.
    pub fn of(file: &'a str) -> Option<Self> {
        let mut lines = file.strip_prefix('\u{feff}').unwrap_or(file).lines();
        if lines.next()?.trim_end() != "---" {
            return None;
        }
        let mut entries: Vec<(&str, Vec<&str>)> = Vec::new();
        for line in lines {
            if matches!(line.trim_end(), "---" | "...") {
                return Some(Self(entries));
            }
            if let Some((name, value)) = entry(line) {
                entries.push((name, vec![value]));
            } else if let Some((_, value)) = entries.last_mut()
                && !line.starts_with('#')
            {
                value.push(line);
            }
        }
        None
    }

    /// The text of an entry, on one line. `None` if it's empty or not there.
    pub fn get(&self, name: &str) -> Option<String> {
        let mut entries = self.0.iter().rev();
        let (_, lines) = entries.find(|(other, _)| *other == name)?;
        let words = text(lines);
        let words: Vec<&str> = words.split_whitespace().collect();
        (!words.is_empty()).then(|| words.join(" "))
    }
}

/// The first line of an entry, such as `name: value`.
fn entry(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once(':')?;
    let name = name.trim_end().trim_matches(['"', '\'']);
    let is_name = !name.is_empty() && !name.contains(char::is_whitespace) && !name.starts_with('#');
    let is_entry = value.is_empty() || value.starts_with(char::is_whitespace);
    (is_name && is_entry).then_some((name, value))
}

fn text(lines: &[&str]) -> String {
    if let [first, more @ ..] = lines
        && is_block(first.trim())
    {
        return more.join("\n");
    }
    unquoted(lines.join("\n").trim()).unwrap_or_else(|| {
        let lines: Vec<&str> = lines.iter().copied().map(without_comment).collect();
        lines.join(" ")
    })
}

/// Whether the text follows on the next lines, as after `description: >-`.
fn is_block(first: &str) -> bool {
    first.strip_prefix(['|', '>']).is_some_and(|rest| {
        let rest = rest.trim_start_matches(|it: char| matches!(it, '+' | '-' | '1'..='9'));
        without_comment(rest).trim().is_empty()
    })
}

/// `None` if the text isn't in quotes, or not completely.
fn unquoted(text: &str) -> Option<String> {
    let mut rest = text.chars();
    let quote = rest.next().filter(|first| matches!(first, '"' | '\''))?;
    let mut content = String::new();
    loop {
        match rest.next()? {
            '\'' if quote == '\'' && rest.as_str().starts_with('\'') => {
                content.extend(rest.next());
            }
            '\\' if quote == '"' => content.extend(escaped(&mut rest)?),
            end if end == quote => break,
            other => content.push(other),
        }
    }
    without_comment(rest.as_str())
        .trim()
        .is_empty()
        .then_some(content)
}

/// What a backslash and the characters after it stand for. `None` if YAML doesn't know it.
fn escaped(rest: &mut Chars) -> Option<Option<char>> {
    let digits = match rest.next()? {
        same @ ('"' | '\\' | '/') => return Some(Some(same)),
        ' ' | 'n' | 'r' | 't' => return Some(Some(' ')),
        // The line goes on in the next one, without a space.
        '\n' => {
            *rest = rest.as_str().trim_start().chars();
            return Some(None);
        }
        'x' => 2,
        'u' => 4,
        'U' => 8,
        _ => return None,
    };
    let number = u32::from_str_radix(rest.as_str().get(..digits)?, 16).ok()?;
    rest.nth(digits - 1);
    char::from_u32(number).map(Some)
}

fn without_comment(line: &str) -> &str {
    let mut before = ' ';
    let comment = line.char_indices().find(|(_, char)| {
        let is_comment = *char == '#' && before.is_whitespace();
        before = *char;
        is_comment
    });
    comment.map_or(line, |(start, _)| &line[..start])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description(yaml: &str) -> Option<String> {
        FrontMatter::of(&format!("---\nname: a\n{yaml}\nend: x\n---\nText"))
            .expect("there's front matter")
            .get("description")
    }

    /// What a real parser makes of these is the same.
    #[test]
    fn every_way_to_write_a_text_works() {
        for (yaml, expected) in [
            ("description: Reads PDF files.", "Reads PDF files."),
            ("description: Reads  PDF files. \r", "Reads PDF files."),
            ("description: Reads # not this", "Reads"),
            ("description: C# and F#", "C# and F#"),
            ("description: Reads\n  PDF\n\n  files.", "Reads PDF files."),
            ("description:\n  Reads PDF files.", "Reads PDF files."),
            (
                "description: >-\n  Reads: PDF\n  files. # 1",
                "Reads: PDF files. # 1",
            ),
            ("description: |2+ # why\n   Reads\n\n   PDF", "Reads PDF"),
            (
                "description: \"Reads \\\"PDF\\\": \\u00fc\\\\ \\n x\" # y",
                "Reads \"PDF\": ü\\ x",
            ),
            (
                "description: 'Reads the user''s # files'",
                "Reads the user's # files",
            ),
            ("description: >\n  Reads.\n# not this", "Reads."),
            ("description: 'Finds \\d+\\n'", "Finds \\d+\\n"),
            ("description: \"\\x52eads\n  files\"", "Reads files"),
            ("description: \"Re\\\n  ads\\\n  \\ files\"", "Reads files"),
            ("\"description\": \"Reads files\"", "Reads files"),
            ("description:\n  'Reads files'", "Reads files"),
            ("description: grüßt 日本", "grüßt 日本"),
            ("description: first\ndescription: last", "last"),
        ] {
            assert_eq!(description(yaml).as_deref(), Some(expected), "{yaml}");
        }
        for empty in ["", "description:", "description: ''", "description: # x"] {
            assert_eq!(description(empty), None, "{empty}");
        }
    }

    /// Real parsers refuse these, at least some of them.
    #[test]
    fn what_isnt_valid_counts_as_text() {
        for (yaml, expected) in [
            ("description:\tReads\tfiles", "Reads files"),
            ("description: Use it when: a, b", "Use it when: a, b"),
            ("description: [Beta] Reads", "[Beta] Reads"),
            ("description: @all `code` *", "@all `code` *"),
            ("description: \"PDF\" files", "\"PDF\" files"),
            ("description: \"Finds \\d+\"", "\"Finds \\d+\""),
            ("description: 'open", "'open"),
            ("description: > quote", "> quote"),
            ("description: See\nhttps://a.b/c", "See https://a.b/c"),
            (
                "description: Reads\nfiles\n- and more",
                "Reads files - and more",
            ),
        ] {
            assert_eq!(description(yaml).as_deref(), Some(expected), "{yaml}");
        }
    }

    #[test]
    fn front_matter_has_a_start_and_an_end() {
        for file in [
            "",
            "name: a",
            "# Title\n---\nname: a\n---",
            "---\nname: a",
            "----\nname: a\n---",
        ] {
            assert!(FrontMatter::of(file).is_none(), "{file}");
        }
        for file in [
            "\u{feff}--- \r\nname: a\r\n--- \r\nname: b",
            "---\nname : a\n...",
        ] {
            let front = FrontMatter::of(file).unwrap();
            assert_eq!(front.get("name").as_deref(), Some("a"), "{file}");
        }
    }
}
