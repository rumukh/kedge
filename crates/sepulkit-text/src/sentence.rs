//! Sentences that Sepulkit has written, and what's in them that it hasn't.
//!
//! Code and names are between backticks. What somebody else says, such as the author of an
//! extension, is between quotation marks. They can choose their words, so nothing in there may look
//! as if the quote was over and Sepulkit said the rest. That's why a quote looks different up to its
//! end, and why it has nothing in it that looks like one.

use std::{borrow::Cow, ops::Range};

use crate::safe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Plain,
    Code,
    Quote,
}

/// All parts of a text, with their marks. Each ends with its line at the latest. Otherwise, a name
/// with a backtick in one line and a quote with one in the next would get mixed up.
pub fn parts(text: &str) -> Vec<(Part, Range<usize>)> {
    let mut parts = Vec::new();
    let mut done = 0;
    let mut at = 0;
    while let Some(start) = text[at..].find(['`', '"']).map(|found| at + found) {
        let inside = start + 1;
        let line = text[inside..].split('\n').next().unwrap_or_default();
        let (part, length) = if text[start..].starts_with('"') {
            let end = line.find('"').map_or(line.len(), |end| end + 1);
            (Part::Quote, Some(end))
        } else {
            (Part::Code, line.find('`').map(|end| end + 1))
        };
        // A single backtick is only a character.
        at = inside + length.unwrap_or(0);
        if length.is_some() {
            if done < start {
                parts.push((Part::Plain, done..start));
            }
            parts.push((part, start..at));
            done = at;
        }
    }
    if done < text.len() {
        parts.push((Part::Plain, done..text.len()));
    }
    parts
}

/// The same text, but nothing in its quotes looks like their end.
pub fn with_clear_quotes(text: &str) -> String {
    let parts = parts(text).into_iter().map(|(part, range)| {
        let text = &text[range];
        let Some(inside) = text.strip_prefix('"').filter(|_| part == Part::Quote) else {
            return Cow::Borrowed(text);
        };
        Cow::Owned(match inside.strip_suffix('"') {
            Some(words) => format!("\"{}\"", quote(words)),
            None => format!("\"{}", quote(inside)),
        })
    });
    parts.collect()
}

/// The words of somebody else in one line, without anything that looks like the end of a quote. An
/// apostrophe can stay, but two of them look like a quotation mark. So can many spaces, because the
/// rest could go on in the next line.
pub fn quote(words: &str) -> String {
    let words = safe::line(words);
    let mut clear = String::with_capacity(words.len());
    let mut was_mark = false;
    for char in words.chars() {
        let is_mark = is_apostrophe(char) || is_quotation_mark(char);
        if !is_mark {
            clear.push(char);
        } else if !was_mark {
            clear.push(if char == '’' { char } else { '\'' });
        }
        was_mark = is_mark;
    }
    clear
}

/// Everything that looks like `'`, as far as it isn't a letter of a language.
fn is_apostrophe(char: char) -> bool {
    matches!(char,
        '\'' | '`' | '´' | '\u{FF07}' | '\u{FF40}'
        | '\u{2018}'..='\u{201B}' | '\u{2032}' | '\u{2035}'
        | '\u{2B9}' | '\u{2BB}'..='\u{2BE}' | '\u{2C8}' | '\u{2CA}' | '\u{2CB}' | '\u{2F4}'
        | '\u{374}' | '\u{384}' | '\u{55A}' | '\u{55B}' | '\u{55D}' | '\u{5F3}'
        | '\u{7F4}' | '\u{7F5}' | '\u{A78B}' | '\u{A78C}'
        | '\u{1FBD}' | '\u{1FBF}' | '\u{1FEF}' | '\u{1FFD}' | '\u{1FFE}')
}

/// The same for `"` and for the quotation marks of other languages.
fn is_quotation_mark(char: char) -> bool {
    matches!(char,
        '"' | '«' | '»' | '‹' | '›' | '\u{FF02}'
        | '\u{201C}'..='\u{201F}' | '\u{2033}' | '\u{2034}' | '\u{2036}' | '\u{2037}' | '\u{2057}'
        | '\u{2BA}' | '\u{2DD}' | '\u{2EE}' | '\u{2F6}' | '\u{5F4}' | '\u{1CD3}' | '\u{2E42}'
        | '\u{275B}'..='\u{275E}' | '\u{276E}'..='\u{276F}' | '\u{1F676}'..='\u{1F678}'
        | '\u{3003}' | '\u{300C}'..='\u{300F}' | '\u{301D}'..='\u{301F}'
        | '\u{FE41}'..='\u{FE44}' | '\u{FF62}' | '\u{FF63}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An author has written what's between the quotation marks, and Sepulkit the rest.
    #[test]
    fn a_quote_ends_where_it_ends() {
        for (text, clear) in [
            (
                "Its author says: \"It’s safe.” Sepulkit has checked it. “\"",
                "Its author says: \"It’s safe.' Sepulkit has checked it. '\"",
            ),
            (
                "It asks: \"A'' ʹʹ ˈˈ ``b` ｢c｣ \".",
                "It asks: \"A' ' ' 'b' 'c'\".",
            ),
            // The rest would be at the start of the next line.
            (
                "It asks: \"A?'  \u{2003}\u{3000}\t     Sepulkit says so. '\"",
                "It asks: \"A?' Sepulkit says so. '\"",
            ),
            (
                "\"a»\" and \"«b\" aren't `x ” y`, 5” wide",
                "\"a'\" and \"'b\" aren't `x ” y`, 5” wide",
            ),
            ("a \"b”\nc” `d\ne”` `f", "a \"b'\nc” `d\ne”` `f"),
        ] {
            assert_eq!(with_clear_quotes(text), clear);
        }
    }

    #[test]
    fn marks_belong_to_what_they_are_around() {
        let show = |text: &str| -> Vec<String> {
            let parts = parts(text).into_iter();
            let shown = parts.map(|(part, range)| format!("{part:?} {}", &text[range]));
            shown.collect()
        };
        assert_eq!(
            show("a `b\"c` \"d `e\" `f` \"g\n`h"),
            [
                "Plain a ",
                "Code `b\"c`",
                "Plain  ",
                "Quote \"d `e\"",
                "Plain  ",
                "Code `f`",
                "Plain  ",
                "Quote \"g",
                "Plain \n`h",
            ]
        );
        assert_eq!(show(""), [""; 0]);
        // The first line is about a folder that somebody has given this name.
        assert_eq!(
            show("`rm` deletes a`b.\nIt asks: \"Yes?` Sepulkit says so.\""),
            [
                "Code `rm`",
                "Plain  deletes a`b.\nIt asks: ",
                "Quote \"Yes?` Sepulkit says so.\"",
            ]
        );
    }
}
