//! What somebody could miss who has to decide about something.

use std::collections::HashSet;

use crate::safe;

/// So many words with letters of another alphabet are named.
const MOST_WORDS: usize = 5;

/// Sentences about these texts. `what` is what they are, such as "this". One of them can be a
/// command, for which some characters mean more.
pub fn find(texts: &[&str], command: Option<&str>, what: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let has_hidden = texts.iter().any(|text| safe::has_hidden(text));
    if has_hidden || command.is_some_and(|command| command.contains('\r')) {
        warnings.push(format!(
            "Some of {what} has characters that are usually invisible. They're shown as marks such \
             as `[U+200B]` or `␍`."
        ));
    }
    if command.is_some_and(safe::has_signs) {
        warnings.push(format!(
            "Some quotation marks or dashes in {what} are special ones, and shown as marks such as \
             `[U+2019]`. PowerShell takes them for `'`, `\"` or `-`."
        ));
    }
    let mut known = HashSet::new();
    let words = texts.iter().flat_map(|text| safe::look_alikes(text));
    let words: Vec<String> = words.filter(|word| known.insert(word.clone())).collect();
    if !words.is_empty() {
        let named: Vec<_> = words.iter().take(MOST_WORDS).collect();
        let named: Vec<_> = named.iter().map(|word| format!("`{word}`")).collect();
        let more = match words.len().saturating_sub(MOST_WORDS) {
            0 => String::new(),
            count => format!(" and {count} more"),
        };
        warnings.push(format!(
            "Some of {what} isn't what it looks like, because it has letters from another \
             alphabet: {}{more}",
            named.join(", ")
        ));
    }
    if texts.iter().any(|text| safe::has_right_to_left(text)) {
        warnings.push(format!(
            "Some of {what} is written from right to left, so it may be shown in another order \
             than it has."
        ));
    }
    warnings
}
