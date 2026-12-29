//! Words of an author in a sentence of Sepulkit. Whoever reads it has to see whose words they are.

use sepulkit_text::{safe, sentence};

/// In characters. A longer quotation would hide what comes after it.
const LONGEST_QUOTATION: usize = 1_000;

/// Without anything that breaks up the line or hides something.
pub fn in_one_line(text: &str) -> String {
    safe::joined(text, usize::MAX)
}

/// Whether it can't be in a name, because the user wouldn't see it or would see something else.
pub(crate) fn is_hidden(name: &str) -> bool {
    name.contains(char::is_control) || safe::has_hidden(name)
}

/// A sentence between quotation marks.
pub fn quoted(text: &str) -> String {
    let words = safe::joined(text, LONGEST_QUOTATION);
    format!("\"{}\"", sentence::quote(&words))
}

/// A name, such as the one of a folder, between backticks. Names with backticks aren't allowed.
pub fn marked(name: &str) -> String {
    format!("`{}`", in_one_line(name).replace('`', "'"))
}
