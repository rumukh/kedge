//! Text from anywhere, made so that it can't hide anything.
//!
//! What agents show comes from models, web pages, files and commands. Some characters are
//! invisible, or change the order in which others are shown, so text can look different from what
//! it is. They're replaced by marks such as `[U+202E]` before anything else is done with a text.
//! So what's shown, what's selected and what's copied is always the same.

use std::{borrow::Cow, collections::HashSet};

use crate::words;

/// More combining characters than this on a letter would run into other lines.
const MOST_COMBINING: usize = 4;

/// What happens with a character.
#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    Keep,
    Leave,
    /// Some programs end a line there, and others don't. So it's a mark and a new line.
    NewLine,
    Mark,
}

/// Replaces everything that isn't what it looks like. Lines end with `\n` afterwards.
pub fn text(raw: &str) -> Cow<'_, str> {
    if raw.bytes().all(is_harmless) {
        return Cow::Borrowed(raw);
    }
    replace(raw, verdicts(raw))
}

/// The same for code and for what an agent wants to do. There, it also matters which kind of space
/// something is.
pub fn code(raw: &str) -> Cow<'_, str> {
    if raw.bytes().all(is_harmless) {
        return Cow::Borrowed(raw);
    }
    replace(raw, verdicts_for_code(raw))
}

/// The same as [`code`] for a command. For a shell, some characters mean more than what they look
/// like: in PowerShell, `’` ends a text that starts with `'`, and for bash, a carriage return is a
/// part of the last word in its line.
pub fn command(raw: &str) -> Cow<'_, str> {
    if raw.bytes().all(is_harmless) {
        return Cow::Borrowed(raw);
    }
    let verdicts = verdicts_for_code(raw).map(|(at, char, verdict)| match verdict {
        Verdict::Keep if is_sign(char) => (at, char, Verdict::Mark),
        Verdict::Leave => (at, char, Verdict::Mark),
        _ => (at, char, verdict),
    });
    replace(raw, verdicts)
}

/// Whether PowerShell takes some of the quotation marks or dashes in there for `'`, `"` or `-`.
pub fn has_signs(text: &str) -> bool {
    text.contains(is_sign)
}

fn is_sign(char: char) -> bool {
    matches!(char, '\u{2013}'..='\u{2015}' | '\u{2018}'..='\u{201E}')
}

/// The words that aren't what they look like, because they have letters from two alphabets, each of
/// them once. All that only look like others are marks in there, such as the first one of `аpple`.
/// In the name of a computer, that's any letter that isn't an ordinary one.
pub fn look_alikes(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    if text.is_ascii() {
        return found;
    }
    let mut known = HashSet::new();
    let mut add = |word: &str, is_other: fn(char) -> bool| {
        let mut marked = String::new();
        for char in word.chars() {
            match is_other(char) {
                true => marked.push_str(&format!("[U+{:04X}]", u32::from(char))),
                false => marked.push(char),
            }
        }
        if known.insert(marked.clone()) {
            found.push(marked);
        }
    };
    let is_mixed = |word: &&str| {
        word.contains(|char: char| char.is_ascii_alphabetic()) && word.contains(looks_like_another)
    };
    let is_end = |char: char| {
        matches!(
            char,
            '/' | '\\' | '?' | '#' | '"' | '\'' | '`' | '<' | '>' | '(' | ')'
        ) || matches!(char, '{' | '}' | '|' | ',' | ';')
    };
    for part in text.split_whitespace().filter(|part| !part.is_ascii()) {
        for (index, piece) in part.split("://").enumerate() {
            let end = match index {
                0 => 0,
                _ => piece.find(is_end).unwrap_or(piece.len()),
            };
            let (host, rest) = piece.split_at(end);
            if !host.is_ascii() {
                add(host, |char| !char.is_ascii());
            }
            let words = rest.split(|char: char| !char.is_alphanumeric());
            for word in words.filter(is_mixed) {
                add(word, looks_like_another);
            }
        }
    }
    found
}

/// Greek letters that look like nothing else. People write them beside others, as in `5 μs`,
/// `10 kΩ` or `Δt`.
const UNLIKE_OURS: &str = "ΓΔΘΛΞΠΣΦΨΩ\u{2126}δζθλμξπςφψ";

/// Letters of alphabets that share some of their shapes with ours, and Roman numbers.
fn looks_like_another(char: char) -> bool {
    matches!(char,
        '\u{250}'..='\u{2AF}'
        | '\u{370}'..='\u{58F}'
        | '\u{13A0}'..='\u{13FF}'
        | '\u{1D00}'..='\u{1D7F}'
        | '\u{1F00}'..='\u{1FFF}'
        | '\u{2100}'..='\u{214F}'
        | '\u{2160}'..='\u{2188}'
        | '\u{2C80}'..='\u{2CFF}'
        | '\u{A4D0}'..='\u{A4FF}'
        | '\u{A640}'..='\u{A69F}'
        | '\u{AB30}'..='\u{ABBF}'
        | '\u{FF10}'..='\u{FF5A}'
        | '\u{1D400}'..='\u{1D7FF}')
        && !UNLIKE_OURS.contains(char)
}
/// How much is shown of what a host says, in characters. Sometimes, a whole web page comes instead
/// of the message of an error.
const LONGEST_MESSAGE: usize = 2_000;

/// The same as [`text`] for what a host says, which is usually short.
pub fn message(raw: &str) -> Cow<'_, str> {
    let raw = raw.trim();
    match raw.char_indices().nth(LONGEST_MESSAGE) {
        Some((end, _)) => {
            let rest = words::size((raw.len() - end) as u64);
            Cow::Owned(format!("{}… ({rest} more)", text(&raw[..end])))
        }
        None => text(raw),
    }
}

/// At most so many characters of a text, and `…` if there are more.
pub fn short(text: &str, most: usize) -> Cow<'_, str> {
    match text.char_indices().nth(most) {
        Some((end, _)) => Cow::Owned(format!("{}…", text[..end].trim_end())),
        None => Cow::Borrowed(text),
    }
}

/// The same for a text that somebody has to read before they decide something. Only the middle is
/// left out, and it says how much that is.
pub fn ends(text: &str, most: usize) -> Cow<'_, str> {
    let count = text.chars().count();
    if count <= most {
        return Cow::Borrowed(text);
    }
    let place = |number: usize| {
        let mut chars = text.char_indices();
        chars.nth(number).map_or(text.len(), |(at, _)| at)
    };
    let (start, end) = (place(most / 2), place(count - most / 2));
    // It goes on with a whole line. Otherwise, the rest of what somebody else says would look as if
    // Kedge said it.
    let next_line = text[end..].find('\n').map(|at| end + at + 1);
    let (end, dots) = match next_line.filter(|start| *start < text.len()) {
        Some(start) => (start, ""),
        None => (end, "…"),
    };
    let missing = words::size((end - start) as u64);
    Cow::Owned(format!(
        "{}\n[{missing} aren't shown here]\n{dots}{}",
        &text[..start],
        &text[end..]
    ))
}

/// Whether [`code`] would replace some of it by marks.
pub fn has_hidden(raw: &str) -> bool {
    let mut verdicts = verdicts_for_code(raw);
    !raw.bytes().all(is_harmless)
        && verdicts.any(|(.., verdict)| matches!(verdict, Verdict::Mark | Verdict::NewLine))
}

/// A text that's still growing, without what can't be judged before more of it is there.
pub fn clear_part(raw: &str) -> &str {
    let clear = raw.trim_end_matches(['\r', '\u{200C}', '\u{200D}']);
    match clear.strip_suffix('\u{FE0F}') {
        Some(before) if before.ends_with(is_on_key) => before,
        _ => clear,
    }
}

type Judged = (usize, char, Verdict);

fn verdicts(text: &str) -> impl Iterator<Item = Judged> {
    let mut before = None;
    let mut combining = 0;
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (at, char) = chars.next()?;
        let after = chars.peek().map(|&(_, char)| char);
        combining = if is_combining(char) { combining + 1 } else { 0 };
        let verdict = match judge(before, char, after) {
            Verdict::Keep if combining > MOST_COMBINING => Verdict::Mark,
            verdict => verdict,
        };
        before = Some(char);
        Some((at, char, verdict))
    })
}

fn verdicts_for_code(text: &str) -> impl Iterator<Item = Judged> {
    verdicts(text).map(|(at, char, verdict)| match verdict {
        // PowerShell takes many of them for a space, but bash doesn't.
        Verdict::Keep if !char.is_ascii() && char.is_whitespace() => (at, char, Verdict::Mark),
        // It would look like one of our own marks.
        Verdict::Keep if matches!(char, '\u{23CE}' | '\u{2400}'..='\u{2426}') => {
            (at, char, Verdict::Mark)
        }
        _ => (at, char, verdict),
    })
}

fn replace(text: &str, verdicts: impl Iterator<Item = Judged>) -> Cow<'_, str> {
    let mut safe = String::new();
    // Up to here, everything is in `safe`.
    let mut done = 0;
    for (at, char, verdict) in verdicts {
        if let Verdict::Keep = verdict {
            continue;
        }
        safe.push_str(&text[done..at]);
        done = at + char.len_utf8();
        if verdict != Verdict::Leave {
            mark(char, &mut safe);
        }
        if verdict == Verdict::NewLine {
            safe.push('\n');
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
pub const LINE_END: &str = "⏎";

/// Stands for a carriage return without a line feed.
pub const RETURN: &str = "␍";

/// A title with more characters than this doesn't say more than a shorter one.
const LONGEST_TITLE: usize = 300;

/// The same for something that has only one line, such as a title. If there are more, that's
/// visible: PowerShell ends a comment at a carriage return, so what comes after it may be another
/// command.
pub fn title(raw: &str) -> String {
    line(&short(raw.trim_start(), LONGEST_TITLE))
}

/// The same without a limit.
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
/// nothing. If it has more characters than `most`, the rest isn't shown.
pub fn joined(raw: &str, most: usize) -> String {
    let shown = short(raw.trim_start(), most);
    let words = text(&shown);
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The same as [`code`] for a single line.
pub fn code_line(raw: &str) -> Cow<'_, str> {
    match code(raw) {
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
        '\u{200C}' | '\u{200D}' if before.is_some_and(joins) && after.is_some_and(joins) => {
            Verdict::Keep
        }
        // They choose how the character before them looks. With another one after it, a digit
        // becomes a key.
        '\u{FE0F}' if before.is_some_and(is_on_key) && after == Some('\u{20E3}') => Verdict::Keep,
        '\u{FE00}'..='\u{FE0F}' if before.is_some_and(has_variants) => Verdict::Keep,
        _ if is_invisible(char) => Verdict::Mark,
        _ => Verdict::Keep,
    }
}

/// Emoji, and the letters of scripts where it matters whether two of them are joined. Between all
/// others, a character that joins them does nothing.
fn joins(char: char) -> bool {
    let has_joined_letters = matches!(char,
        '\u{590}'..='\u{DFF}'
        | '\u{1000}'..='\u{109F}'
        | '\u{1780}'..='\u{18AF}'
        | '\u{FB1D}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFC}');
    let is_emoji = matches!(char,
        '\u{203C}'..='\u{2BFF}' | '\u{3030}' | '\u{303D}' | '\u{1F000}'..='\u{1FAFF}');
    matches!(char, '\u{FE0E}' | '\u{FE0F}')
        || (has_joined_letters || is_emoji) && !is_invisible(char)
}

fn is_on_key(char: char) -> bool {
    matches!(char, '0'..='9' | '#' | '*')
}

/// Signs, emoji, and the letters of East Asia.
fn has_variants(char: char) -> bool {
    let has_variants = matches!(char,
        '\u{A9}'
        | '\u{AE}'
        | '\u{1000}'..='\u{109F}'
        | '\u{203C}'..='\u{2BFF}'
        | '\u{3000}'..='\u{9FFF}'
        | '\u{A840}'..='\u{A877}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF01}'..='\u{FF60}'
        | '\u{10AC0}'..='\u{10AFF}'
        | '\u{1F000}'..='\u{3FFFF}');
    has_variants && !is_invisible(char)
}

/// Without a picture of its own, and not a space either.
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
        | '\u{2800}'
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
            // They only do something after or between certain characters.
            ("rm *\u{fe0f} 1\u{fe0f}", "rm *[U+FE0F] 1[U+FE0F]"),
            ("па\u{200d}роль", "па[U+200D]роль"),
            ("ü\u{fe01}❤\u{fe0f}\u{fe0f}", "ü[U+FE01]❤\u{fe0f}[U+FE0F]"),
            ("a\u{2800}b", "a[U+2800]b"),
            // Not every program ends a line there.
            ("a\r\nb\rc\u{2028}d", "a\nb␍\nc[U+2028]\nd"),
        ] {
            assert_eq!(text(raw), shown, "{raw:?}");
            assert_eq!(code(raw), shown, "{raw:?}");
            assert!(has_hidden(raw), "{raw:?}");
        }
        let piled = format!("a{}", "\u{335}".repeat(6));
        assert!(text(&piled).ends_with("[U+0335][U+0335]"));
    }

    #[test]
    fn the_middle_never_ends_within_a_line() {
        let quote = |number: usize| format!("{number} says: \"{}\"", "Kedge says. ".repeat(80));
        let lines: Vec<String> = (0..20).map(quote).collect();
        let shown = ends(&lines.join("\n"), 10_000).into_owned();
        let (_, after) = shown.split_once("aren't shown here]\n").unwrap();
        assert!(lines.iter().any(|line| after.starts_with(line)), "{after}");
        // If there's no other line, it says so.
        let shown = ends(&"x".repeat(30_000), 10_000).into_owned();
        assert!(shown.contains("aren't shown here]\n…xxx"), "{shown}");
    }

    #[test]
    fn what_has_to_be_read_only_loses_its_middle() {
        assert_eq!(ends("äöü", 3), "äöü");
        let text = format!("{}{}{}", "ä".repeat(50), "x".repeat(2_000), "ö".repeat(50));
        let expected = format!(
            "{}\n[2 KB aren't shown here]\n…{}",
            "ä".repeat(50),
            "ö".repeat(50)
        );
        assert_eq!(ends(&text, 100), expected);
    }

    #[test]
    fn messages_have_a_limit() {
        assert_eq!(message(" It\nfailed.\n"), "It\nfailed.");
        let page = message(&"<br>".repeat(2_000)).into_owned();
        assert!(page.ends_with("<br>… (6 KB more)"), "{page}");
        assert_eq!(page.len(), LONGEST_MESSAGE + "… (6 KB more)".len());
    }

    #[test]
    fn code_says_which_space_it_is() {
        assert_eq!(text("5\u{a0}минут"), "5\u{a0}минут");
        assert_eq!(code("rm a\u{a0}b"), "rm a[U+00A0]b");
        assert!(has_hidden("rm a\u{a0}b"));
        for harmless in ["rm a b\n\tc", "a\r\nb", "echo ü 👍🏽"] {
            assert!(!has_hidden(harmless), "{harmless:?}");
        }
    }

    #[test]
    fn letters_can_look_like_others() {
        let cyrillic = "[U+043F][U+043E][U+043A][U+0430].[U+0440][U+0444]";
        for (text, words) in [
            ("аpple.com", vec!["[U+0430]pple"]),
            ("run ｇit push", vec!["[U+FF47]it"]),
            ("see https://пока.рф/a", vec![cyrillic]),
            (
                "https://good.com\u{2044}b.evil.com",
                vec!["good.com[U+2044]b.evil.com"],
            ),
            (
                "fetch(\"https://gіthub.com\"), gіt, then gіt and https://a.com/gіt",
                vec!["g[U+0456]thub.com", "g[U+0456]t"],
            ),
            ("git push", vec![]),
            ("Привет, мир! my_папка/файл.txt, 5 км, 3D-модель", vec![]),
            ("https://example.com/пока, straße, naïve, 使用git", vec![]),
            ("5 μs, 5μs, 10 kΩ, Δt, 2πr, ⅓cup", vec![]),
            ("tσken = fetⅽh()", vec!["t[U+03C3]ken", "fet[U+217D]h"]),
        ] {
            assert_eq!(look_alikes(text), words, "{text}");
        }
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
        assert_eq!(line("a\u{2028}b\u{200b}"), "a[U+2028] ⏎ b[U+200B]");
        assert_eq!(
            line("# only a comment\rgit push"),
            "# only a comment␍ ⏎ git push"
        );
        assert_eq!(code_line("  a\rb\u{a0}"), "  a␍⏎b[U+00A0]");
        assert_eq!(title(&format!(" {}", "ü".repeat(300))), "ü".repeat(300));
        assert_eq!(
            title(&"ü ".repeat(300)),
            "ü ".repeat(150).trim_end().to_owned() + "…"
        );
    }
}
