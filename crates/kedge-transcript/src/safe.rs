//! Text from anywhere, made so that it can't hide anything.
//!
//! What agents show comes from models, web pages, files and commands. Some characters are
//! invisible, or change the order in which others are shown, so text can look different from what
//! it is. They're replaced by marks such as `[U+202E]` before anything else is done with a text.
//! So what's shown, what's selected and what's copied is always the same.

use std::borrow::Cow;

/// More combining characters than this on a letter would run into other lines.
const MOST_COMBINING: usize = 4;

/// What happens with a character.
enum Verdict {
    Keep,
    Leave,
    NewLine,
    Mark,
}

/// Replaces everything that isn't what it looks like. Lines end with `\n` afterwards.
pub fn text(text: &str) -> Cow<'_, str> {
    if text.bytes().all(is_harmless) {
        return Cow::Borrowed(text);
    }
    let mut safe = String::new();
    // Up to here, everything is in `safe`.
    let mut done = 0;
    let mut before = None;
    let mut combining = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, char)) = chars.next() {
        let after = chars.peek().map(|&(_, char)| char);
        combining = if is_combining(char) { combining + 1 } else { 0 };
        let verdict = match judge(before, char, after) {
            Verdict::Keep if combining > MOST_COMBINING => Verdict::Mark,
            verdict => verdict,
        };
        before = Some(char);
        if let Verdict::Keep = verdict {
            continue;
        }
        safe.push_str(&text[done..at]);
        done = at + char.len_utf8();
        match verdict {
            Verdict::Keep | Verdict::Leave => {}
            Verdict::NewLine => safe.push('\n'),
            Verdict::Mark => mark(char, &mut safe),
        }
    }
    if done == 0 {
        return Cow::Borrowed(text);
    }
    safe.push_str(&text[done..]);
    Cow::Owned(safe)
}

/// The same for what a command has printed. Colours and other instructions for terminals are left
/// out, and a line that was written again and again, such as a progress bar, is shown once.
pub fn output(raw: &str) -> Cow<'_, str> {
    if !raw.bytes().any(|byte| matches!(byte, b'\x1b' | b'\r')) {
        return text(raw);
    }
    let plain = without_instructions(raw);
    let mut lines = String::with_capacity(plain.len());
    for line in plain.split_inclusive('\n') {
        let (line, end) = match line.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (line, ""),
        };
        // Whatever comes after a carriage return is written over what's there.
        let mut last = "";
        for version in line.split('\r').filter(|version| !version.is_empty()) {
            let mut uncovered = last.chars().skip(version.chars().count());
            if uncovered.any(|char| !char.is_whitespace()) {
                lines.push_str(last);
                lines.push('\n');
            }
            last = version;
        }
        lines.push_str(last);
        lines.push_str(end);
    }
    Cow::Owned(text(&lines).into_owned())
}

/// Stands for the end of a line where there's only one.
const LINE_END: &str = "⏎";

/// The same for something that has only one line, such as a title. If there are more, that's
/// visible: PowerShell ends a comment at a carriage return, so what comes after it may be another
/// command.
pub fn line(raw: &str) -> String {
    let safe = text(raw.trim());
    let mut line = String::with_capacity(safe.len());
    for (index, part) in safe.split('\n').enumerate() {
        if index > 0 {
            line.push(' ');
            line.push_str(LINE_END);
        }
        for word in part.split_whitespace() {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    line
}

/// The same for what's only read, such as the message of an error. The ends of its lines say
/// nothing.
pub fn joined(raw: &str) -> String {
    text(raw).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The same for a line of code, which keeps all its spaces.
pub fn code_line(raw: &str) -> Cow<'_, str> {
    match text(raw) {
        safe if safe.contains('\n') => Cow::Owned(safe.replace('\n', LINE_END)),
        safe => safe,
    }
}

/// Whether some of it is written from right to left. Then even harmless characters are shown in
/// another order than they have.
pub fn has_right_to_left(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|char| {
            matches!(char,
                '\u{590}'..='\u{8FF}'
                | '\u{FB1D}'..='\u{FDFF}'
                | '\u{FE70}'..='\u{FEFC}'
                | '\u{10800}'..='\u{10FFF}'
                | '\u{1E800}'..='\u{1EFFF}')
        })
}

/// Whether a text with only such bytes needs no closer look.
fn is_harmless(byte: u8) -> bool {
    matches!(byte, b' '..=b'~' | b'\n' | b'\t')
}

fn mark(char: char, safe: &mut String) {
    let code = u32::from(char);
    match code {
        // There are pictures of these.
        0..0x20 => safe.extend(char::from_u32(0x2400 + code)),
        0x7F => safe.push('\u{2421}'),
        _ => safe.push_str(&format!("[U+{code:04X}]")),
    }
}

fn judge(before: Option<char>, char: char, after: Option<char>) -> Verdict {
    match char {
        ' '..='~' | '\n' | '\t' => Verdict::Keep,
        '\r' if after == Some('\n') => Verdict::Leave,
        '\r' | '\u{2028}' | '\u{2029}' => Verdict::NewLine,
        '\0'..'\u{A0}' => Verdict::Mark,
        // They join emoji and the letters of some scripts, and do nothing between others.
        '\u{200C}' | '\u{200D}' if before.is_some_and(joins) && after.is_some_and(joins) => {
            Verdict::Keep
        }
        // They choose how the character before them looks.
        '\u{FE00}'..='\u{FE0F}' if before.is_some_and(has_variants) => Verdict::Keep,
        _ if is_invisible(char) => Verdict::Mark,
        _ => Verdict::Keep,
    }
}

fn joins(char: char) -> bool {
    !char.is_ascii() && (matches!(char, '\u{FE0E}' | '\u{FE0F}') || !is_invisible(char))
}

fn has_variants(char: char) -> bool {
    matches!(char, '0'..='9' | '#' | '*') || !char.is_ascii() && !is_invisible(char)
}

/// Without a picture of its own, and not an ordinary space either.
fn is_invisible(char: char) -> bool {
    matches!(char,
        '\u{AD}'
        | '\u{34F}'
        | '\u{61C}'
        | '\u{115F}'..='\u{1160}'
        | '\u{17B4}'..='\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF0}'..='\u{FFFB}'
        | '\u{13430}'..='\u{1343F}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}')
}

fn is_combining(char: char) -> bool {
    matches!(char,
        '\u{300}'..='\u{36F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE20}'..='\u{FE2F}')
}

/// Leaves out what only tells a terminal what to do.
fn without_instructions(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\x1b') {
        plain.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        rest = &rest[instruction(rest)..];
    }
    plain.push_str(rest);
    plain
}

/// How long the instruction after an escape character is.
fn instruction(text: &str) -> usize {
    let bytes = text.as_bytes();
    let end = |start: usize, is_end: fn(u8) -> bool| {
        let rest = bytes.get(start..).unwrap_or_default();
        let end = rest.iter().position(|&byte| is_end(byte));
        // Without an end, it's not an instruction, and shouldn't swallow everything.
        end.map(|end| start + end)
    };
    match bytes.first() {
        Some(b'[') => {
            let end = end(1, |byte| !matches!(byte, b' '..=b'?'));
            end.map_or(bytes.len(), |end| match bytes[end] {
                b'@'..=b'~' => end + 1,
                _ => end,
            })
        }
        // A title or a link, up to an end mark.
        Some(b']' | b'P' | b'X' | b'^' | b'_') => {
            match end(1, |byte| matches!(byte, b'\x07' | b'\x1b' | b'\n')) {
                Some(end) if bytes[end] == b'\x07' => end + 1,
                Some(end) if bytes[end..].starts_with(b"\x1b\\") => end + 2,
                Some(end) => end,
                None => 1,
            }
        }
        Some(b' '..=b'/') => match end(1, |byte| !matches!(byte, b' '..=b'/')) {
            Some(end) if matches!(bytes[end], b'0'..=b'~') => end + 1,
            Some(end) => end,
            None => bytes.len(),
        },
        Some(b'0'..=b'~') => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_text_stays_as_it_is() {
        for fine in [
            "",
            "Just text.\n\tIndented",
            "Привет, 世界 ñ",
            "👨‍👩‍👧 ❤️ 1️⃣ ❤️‍🔥 👍🏽",
            "می‌خواهم",
            "क्‍ष",
            "a\u{a0}b",
            "e\u{301}",
        ] {
            assert!(matches!(text(fine), Cow::Borrowed(same) if same == fine));
        }
    }

    #[test]
    fn nothing_can_be_hidden() {
        for (raw, shown) in [
            ("a\u{202e}b\u{202c}", "a[U+202E]b[U+202C]"),
            ("rm\u{200b} x", "rm[U+200B] x"),
            ("pay\u{200d}pal", "pay[U+200D]pal"),
            ("a\u{fe0f}", "a[U+FE0F]"),
            ("x\u{e0041}\u{e007f}", "x[U+E0041][U+E007F]"),
            ("a\0b\x1b[31m\x08\x7f", "a␀b␛[31m␈␡"),
            ("\u{feff}a\u{ad}b\u{85}", "[U+FEFF]a[U+00AD]b[U+0085]"),
            ("a\r\nb\rc\u{2028}d", "a\nb\nc\nd"),
        ] {
            assert_eq!(text(raw), shown, "{raw:?}");
        }
        let piled = format!("a{}", "\u{335}".repeat(6));
        assert!(text(&piled).ends_with("[U+0335][U+0335]"));
    }

    #[test]
    fn outputs_lose_their_colours_but_no_text() {
        for (raw, shown) in [
            ("\x1b[31;1mred\x1b[0m text", "red text"),
            ("\x1b[8mhidden\x1b[m", "hidden"),
            (
                "\x1b]0;title\x07x\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\",
                "xlink",
            ),
            ("\x1b(Bx\x1b=y\x1bMz", "xyz"),
            // Whatever isn't complete swallows nothing.
            ("\x1b]never ends", "never ends"),
            ("\x1b[3", ""),
            ("a\x1b[\nb", "a\nb"),
            ("\x1bä", "ä"),
        ] {
            assert_eq!(output(raw), shown, "{raw:?}");
        }
    }

    #[test]
    fn progress_bars_are_shown_once() {
        for (raw, shown) in [
            ("a\r\nb\r\r\nc", "a\nb\nc"),
            (" 10%\r 50%\r100%\ndone", "100%\ndone"),
            ("100%\r", "100%"),
            ("a long line\r           \rok", "ok"),
            // It would only cover the start, so nothing is lost.
            ("delete everything\rfine", "delete everything\nfine"),
        ] {
            assert_eq!(output(raw), shown, "{raw:?}");
        }
    }

    #[test]
    fn titles_have_one_line() {
        assert_eq!(line("  Run  a\tb\r\n"), "Run a b");
        assert_eq!(line("a\u{2028}b\u{200b}"), "a ⏎ b[U+200B]");
        assert_eq!(
            line("# only a comment\rgit push"),
            "# only a comment ⏎ git push"
        );
        assert_eq!(code_line("  a\rb"), "  a⏎b");
    }
}
