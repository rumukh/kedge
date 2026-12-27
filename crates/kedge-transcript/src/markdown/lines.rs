//! What a line of Markdown can start or end.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start {
    Nothing,
    Heading,
    Rule,
    /// Backticks or tildes before code.
    Fence {
        mark: u8,
        length: usize,
        indent: usize,
    },
    Item {
        /// How far everything that belongs to it is indented.
        content: usize,
        /// Whether it can follow a paragraph without an empty line.
        interrupts: bool,
    },
}

impl Start {
    /// Whether this can follow a paragraph without an empty line. A line below text can also mean
    /// that the text is a heading, so rules don't count.
    pub fn interrupts(self) -> bool {
        match self {
            Self::Heading | Self::Fence { .. } => true,
            Self::Item { interrupts, .. } => interrupts,
            Self::Nothing | Self::Rule => false,
        }
    }
}

/// How far a line is indented, in columns.
pub fn indent(line: &str) -> usize {
    let mut columns = 0;
    for byte in line.bytes() {
        match byte {
            b' ' => columns += 1,
            b'\t' => columns += 4 - columns % 4,
            _ => break,
        }
    }
    columns
}

pub fn start(line: &str) -> Start {
    let indent = indent(line);
    // Such a line is code, or goes on with what's before it.
    if indent >= 4 {
        return Start::Nothing;
    }
    let text = line.trim_start();
    let first = text.bytes().next().unwrap_or_default();
    let length = run(text, first);
    match first {
        b'#' if length <= 6 && is_gap(&text[length..]) => Start::Heading,
        b'`' | b'~' if length >= 3 => {
            // Otherwise, it's code within a sentence.
            if first == b'`' && text[length..].contains('`') {
                return Start::Nothing;
            }
            Start::Fence {
                mark: first,
                length,
                indent,
            }
        }
        b'-' | b'*' | b'_' if is_rule(text, first) => Start::Rule,
        b'-' | b'*' | b'+' => item(text, 1, indent, true),
        b'0'..=b'9' => {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            let is_marker = matches!(text.as_bytes().get(digits), Some(b'.' | b')'));
            if !is_marker || digits > 9 {
                return Start::Nothing;
            }
            item(text, digits + 1, indent, text[..digits].parse() == Ok(1))
        }
        _ => Start::Nothing,
    }
}

fn item(text: &str, marker: usize, indent: usize, interrupts: bool) -> Start {
    let after = &text[marker..];
    if !is_gap(after) {
        return Start::Nothing;
    }
    let is_empty = after.trim().is_empty();
    // More spaces than this belong to code in the item.
    let spaces = match self::indent(after) {
        spaces @ 1..=4 if !is_empty => spaces,
        _ => 1,
    };
    Start::Item {
        content: indent + marker + spaces,
        interrupts: interrupts && !is_empty,
    }
}

/// How many marks of quotes and list items follow each other at the start of a line. It stops
/// counting at `most`.
pub fn depth(line: &str, most: usize) -> usize {
    let mut rest = line.trim_start();
    for depth in 0..most {
        rest = match rest.strip_prefix('>') {
            Some(after) => after.trim_start(),
            None => match start(rest) {
                Start::Item { content, .. } => rest[content.min(rest.len())..].trim_start(),
                _ => return depth,
            },
        };
    }
    most
}

/// How many of these follow each other at the start.
pub fn run(text: &str, mark: u8) -> usize {
    text.bytes().take_while(|&byte| byte == mark).count()
}

fn is_gap(text: &str) -> bool {
    matches!(text.bytes().next(), None | Some(b' ' | b'\t'))
}

fn is_rule(text: &str, mark: u8) -> bool {
    let is_part = |byte: u8| byte == mark || matches!(byte, b' ' | b'\t');
    text.bytes().all(is_part) && text.bytes().filter(|&byte| byte == mark).count() >= 3
}

pub fn ends_fence(line: &str, mark: u8, length: usize) -> bool {
    let text = line.trim();
    indent(line) < 4 && text.len() >= length && text.bytes().all(|byte| byte == mark)
}

/// Whether this could become such a line when there's more of it.
pub fn may_end_fence(line: &str) -> bool {
    let text = line.trim();
    !text.is_empty() && text.bytes().all(|byte| matches!(byte, b'`' | b'~'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_told_apart() {
        let item = |content, interrupts| Start::Item {
            content,
            interrupts,
        };
        let fence = |mark, length, indent| Start::Fence {
            mark,
            length,
            indent,
        };
        for (line, expected) in [
            ("text", Start::Nothing),
            ("", Start::Nothing),
            ("# Title", Start::Heading),
            ("#hashtag", Start::Nothing),
            ("---", Start::Rule),
            ("- - -", Start::Rule),
            ("***", Start::Rule),
            ("**bold**", Start::Nothing),
            ("- item", item(2, true)),
            ("  -   item", item(6, true)),
            ("-", item(2, false)),
            ("-item", Start::Nothing),
            ("1. item", item(3, true)),
            ("10) item", item(4, false)),
            ("2026 was", Start::Nothing),
            ("1.5 times", Start::Nothing),
            ("    - code", Start::Nothing),
            ("```rust", fence(b'`', 3, 0)),
            (" ~~~~", fence(b'~', 4, 1)),
            ("```a``` b", Start::Nothing),
        ] {
            assert_eq!(start(line), expected, "{line:?}");
        }
    }
}
