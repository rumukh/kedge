//! Words of an author in a sentence of Kedge. Whoever reads it has to see whose words they are.

/// In characters. A longer quotation would hide what comes after it.
const LONGEST_QUOTATION: usize = 1_000;

/// Some characters break up a line or turn its order around, and then what an author has written
/// could look like something that Kedge says.
pub fn in_one_line(text: &str) -> String {
    text.replace(['\n', '\t', '\r'], " ")
        .replace(is_tricky, "\u{fffd}")
}

pub(crate) fn is_tricky(char: char) -> bool {
    char.is_control()
        || matches!(
            char,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// A sentence between quotation marks.
pub fn quoted(text: &str) -> String {
    let mut line = in_one_line(text.trim()).replace('"', "'");
    if let Some((end, _)) = line.char_indices().nth(LONGEST_QUOTATION) {
        line.truncate(end);
        line.push('…');
    }
    format!("\"{line}\"")
}

/// A name, such as the one of a folder, between backticks. Names with backticks aren't allowed.
pub(crate) fn marked(name: &str) -> String {
    format!("`{}`", in_one_line(name).replace('`', "'"))
}
