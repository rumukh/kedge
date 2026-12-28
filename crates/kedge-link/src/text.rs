//! Text that comes from somewhere else, so nobody knows what's in there.

use std::{borrow::Cow, fmt::Write};

/// In characters. A name has to fit into a list.
const LONGEST_NAME: usize = 48;

/// Shows characters that would do something to a terminal, or that change what other text looks
/// like. Everything that comes from models and commands can have them, and a user who's asked for
/// approval has to see what's really there.
pub fn clean(text: &str) -> Cow<'_, str> {
    if !text.contains(is_tricky) {
        return Cow::Borrowed(text);
    }
    let mut clean = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            // Half of a line break.
            '\r' if rest.peek() == Some(&'\n') => {}
            // It would go back to the start of the line and hide what's there. But for PowerShell,
            // for example, another command follows.
            '\r' => clean.push('\n'),
            c if is_tricky(c) => drop(write!(clean, "{}", c.escape_unicode())),
            c => clean.push(c),
        }
    }
    Cow::Owned(clean)
}

pub fn is_tricky(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        // These change the order in which text is shown.
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' => true,
        '\u{2066}'..='\u{2069}' => true,
        // These are invisible. Emojis and some scripts need the joiners and the variation selectors,
        // so those aren't among them.
        '\u{00AD}' | '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' => true,
        '\u{180B}'..='\u{180F}' | '\u{200B}' | '\u{2060}'..='\u{2065}' => true,
        '\u{206A}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' => true,
        '\u{FFF0}'..='\u{FFF8}' | '\u{E0000}'..='\u{E00FF}' | '\u{E01F0}'..='\u{E0FFF}' => true,
        c => c.is_control(),
    }
}

/// A name that another device has sent. It's one short line, and nothing in it is hidden.
pub fn clean_name(name: &str) -> String {
    // No name needs more than that, and whoever sends more doesn't mean well.
    let name: String = name.chars().take(LONGEST_NAME * 4).collect();
    let words = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean(&words);
    match clean.char_indices().nth(LONGEST_NAME) {
        Some((end, _)) => format!("{}…", clean[..end].trim_end()),
        None if clean.is_empty() => "a device without a name".into(),
        None => clean.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_a_model_writes_can_control_the_terminal() {
        let harmless = "Größe\t10 — 👩‍💻\n";
        assert_eq!(clean(harmless), harmless);
        assert_eq!(clean("a\r\nb\rc"), "a\nb\nc");
        assert_eq!(clean("\x1b[2Jrm\x08\x08ls"), "\\u{1b}[2Jrm\\u{8}\\u{8}ls");
        assert_eq!(clean("\u{202e}txt.exe"), "\\u{202e}txt.exe");
        assert_eq!(clean("\u{9b}31m"), "\\u{9b}31m");
        assert_eq!(clean("a\u{200b}.txt"), "a\\u{200b}.txt");
    }

    #[test]
    fn a_name_from_elsewhere_is_one_short_line() {
        assert_eq!(clean_name("  My\n laptop\t 2 "), "My laptop 2");
        assert_eq!(clean_name("pc\u{202e}\x1b[2J"), "pc\\u{202e}\\u{1b}[2J");
        assert_eq!(clean_name(" \r\n"), "a device without a name");
        for long in ["ä".repeat(1_000), "\u{202e}".repeat(1_000)] {
            assert_eq!(clean_name(&long).chars().count(), LONGEST_NAME + 1);
        }
    }
}
