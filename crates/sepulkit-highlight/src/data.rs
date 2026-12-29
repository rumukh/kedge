//! YAML, configuration files and differences between files.

use crate::{
    Inside, Kind, Place, Spans, add,
    scan::{Scan, is_space, is_word},
};

const DOUBLE: u8 = 0;
const SINGLE: u8 = 1;
const TRIPLE_DOUBLE: u8 = 2;
const TRIPLE_SINGLE: u8 = 3;

/// Goes to the end of a string, or of the line.
fn string(scan: &mut Scan, place: &mut Place, spans: &mut Spans, quote: u8) {
    let (end, escape) = match quote {
        SINGLE => ("'", None),
        TRIPLE_DOUBLE => ("\"\"\"", Some(b'\\')),
        TRIPLE_SINGLE => ("'''", None),
        _ => ("\"", Some(b'\\')),
    };
    let first = end.bytes().next();
    let mut start = scan.at;
    place.inside = Inside::String { quote };
    while !scan.is_done() {
        scan.skip_while(|byte| Some(byte) != escape && Some(byte) != first);
        let at = scan.at;
        if scan.is_done() {
            break;
        } else if scan.byte() == escape {
            add(spans, start..at, Kind::String);
            scan.escape();
            add(spans, at..scan.at, Kind::Escape);
            start = scan.at;
        } else if scan.take(end) {
            // `''` in single quotes.
            if quote == SINGLE && scan.take("'") {
                continue;
            }
            place.inside = Inside::Nothing;
            break;
        } else {
            scan.at += 1;
        }
    }
    add(spans, start..scan.at, Kind::String);
}

/// A number, a date or a word such as `true`. Everything else is ordinary text.
fn value(scan: &mut Scan, spans: &mut Spans, is_end: impl Fn(u8) -> bool) {
    let start = scan.at;
    scan.skip_char();
    scan.skip_while(|byte| !is_space(byte) && !is_end(byte));
    let word = &scan.text[start..scan.at];
    let digits = word.trim_start_matches(['+', '-', '.']);
    let is_number = digits.starts_with(|first: char| first.is_ascii_digit())
        && digits
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || b"._-+:xobTZ".contains(&byte));
    let is_constant = matches!(
        word,
        "true"
            | "false"
            | "null"
            | "True"
            | "False"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "~"
            | "inf"
            | "nan"
    );
    if is_number {
        add(spans, start..scan.at, Kind::Number);
    } else if is_constant {
        add(spans, start..scan.at, Kind::Constant);
    }
}

pub(crate) fn yaml(text: &str, place: &mut Place, spans: &mut Spans) {
    let mut scan = Scan::new(text);
    let indent = text.len() - text.trim_start().len();
    if let Inside::Indented { more_than } = place.inside {
        if indent == text.len() || indent > usize::from(more_than) {
            return add(spans, indent..text.len(), Kind::String);
        }
        place.inside = Inside::Nothing;
    }
    if place.inside == Inside::Nothing && matches!(text.trim_end(), "---" | "...") {
        return add(spans, 0..3, Kind::Keyword);
    }
    // Where a key can start.
    let mut is_key = true;
    // How far the text of the current key has to be indented.
    let mut level = indent;
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        if let Inside::String { quote } = place.inside {
            string(&mut scan, place, spans, quote);
            is_key = false;
            continue;
        }
        let is_word_start = start == 0 || is_space(text.as_bytes()[start - 1]);
        match byte {
            _ if is_space(byte) => scan.skip_spaces(),
            b'#' if is_word_start => {
                scan.skip_rest();
                add(spans, start..scan.at, Kind::Comment);
            }
            b'-' | b'?' if is_key && scan.peek(1).is_none_or(is_space) => {
                scan.at += 1;
                level = start;
            }
            b'{' | b'[' | b',' => {
                scan.at += 1;
                is_key = true;
            }
            b'}' | b']' => scan.at += 1,
            b'&' | b'*' | b'!' if is_word_start => {
                scan.skip_while(|byte| !is_space(byte) && byte != b',');
                add(spans, start..scan.at, Kind::Attribute);
            }
            b'|' | b'>' if !is_key => {
                scan.skip_while(|byte| b"|>+-0123456789".contains(&byte));
                if scan.next_visible().is_none_or(|next| next == b'#') {
                    let more_than = u8::try_from(level).unwrap_or(u8::MAX);
                    place.inside = Inside::Indented { more_than };
                    scan.skip_spaces();
                    let start = scan.at;
                    scan.skip_rest();
                    return add(spans, start..scan.at, Kind::Comment);
                }
            }
            _ => {
                if is_key && let Some(end) = key(scan.rest()) {
                    scan.at += end;
                    add(spans, start..scan.at, Kind::Property);
                    scan.skip_spaces();
                    scan.take(":");
                    level = start;
                    is_key = false;
                } else if byte == b'"' || byte == b'\'' {
                    scan.at += 1;
                    add(spans, start..scan.at, Kind::String);
                    let quote = match byte {
                        b'"' => DOUBLE,
                        _ => SINGLE,
                    };
                    place.inside = Inside::String { quote };
                } else {
                    value(&mut scan, spans, |byte| b",]}".contains(&byte));
                    is_key = false;
                }
            }
        }
    }
}

/// How long the key is that starts here, if there is one.
fn key(rest: &str) -> Option<usize> {
    let quote = rest.bytes().next().filter(|byte| b"\"'".contains(byte));
    if let Some(quote) = quote {
        let end = 2 + rest[1..].find(char::from(quote))?;
        let is_key = rest[end..].trim_start().starts_with(':');
        return is_key.then_some(end);
    }
    let bytes = rest.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b':' if bytes.get(at + 1).is_none_or(|next| is_space(*next)) => {
                return (at > 0).then_some(at);
            }
            b',' | b'{' | b'}' | b'[' | b']' | b'"' | b'\'' => return None,
            b'#' if at > 0 && is_space(bytes[at - 1]) => return None,
            _ => {}
        }
    }
    None
}

/// TOML, INI, `.env`, `.properties` and others that consist of `name = value`.
pub(crate) fn settings(text: &str, place: &mut Place, spans: &mut Spans) {
    let mut scan = Scan::new(text);
    let mut is_key = place.inside == Inside::Nothing;
    let mut open = match place.inside {
        Inside::List { open } => open,
        _ => 0,
    };
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        if let Inside::String { quote } = place.inside {
            string(&mut scan, place, spans, quote);
            continue;
        }
        place.inside = Inside::Nothing;
        let is_word_start = start == 0 || is_space(text.as_bytes()[start - 1]);
        match byte {
            _ if is_space(byte) => scan.skip_spaces(),
            b'#' | b';' if is_word_start => {
                scan.skip_rest();
                add(spans, start..scan.at, Kind::Comment);
            }
            b'[' if is_key && scan.is_first() && text.trim_end().ends_with(']') => {
                scan.at = text.trim_end().len();
                add(spans, start..scan.at, Kind::Heading);
            }
            b'[' if is_key && scan.is_first() && text.contains(']') => {
                scan.skip_while(|byte| byte != b']');
                scan.skip_while(|byte| byte == b']');
                add(spans, start..scan.at, Kind::Heading);
            }
            _ if is_key => {
                let Some(end) = text[start..].find(['=', ':']) else {
                    is_key = false;
                    continue;
                };
                scan.at += end;
                let name = text[start..scan.at].trim_end();
                add(spans, start..start + name.len(), Kind::Property);
                scan.at += 1;
                is_key = false;
            }
            b'"' | b'\'' => {
                let quote = match (byte, scan.rest()) {
                    (b'"', rest) if rest.starts_with("\"\"\"") => TRIPLE_DOUBLE,
                    (b'"', _) => DOUBLE,
                    (_, rest) if rest.starts_with("'''") => TRIPLE_SINGLE,
                    _ => SINGLE,
                };
                scan.at += if quote >= TRIPLE_DOUBLE { 3 } else { 1 };
                add(spans, start..scan.at, Kind::String);
                string(&mut scan, place, spans, quote);
                if quote < TRIPLE_DOUBLE {
                    place.inside = Inside::Nothing;
                }
            }
            b',' | b'{' => {
                scan.at += 1;
                // `{ a = 1, b = 2 }`
                let rest = scan.rest().trim_start();
                let name = rest
                    .bytes()
                    .take_while(|byte| is_word(*byte) || matches!(byte, b'-' | b'.' | b'"'));
                is_key = rest[name.count()..].trim_start().starts_with('=');
            }
            b'[' | b']' | b'}' | b'=' => {
                scan.at += 1;
                match byte {
                    b'[' => open = open.saturating_add(1),
                    b']' => open = open.saturating_sub(1),
                    _ => {}
                }
            }
            _ => value(&mut scan, spans, |byte| b",]}".contains(&byte)),
        }
    }
    if place.inside == Inside::Nothing && open > 0 {
        place.inside = Inside::List { open };
    }
}

/// What `git diff` prints.
pub(crate) fn diff(text: &str, spans: &mut Spans) {
    let starts = |starts: &[&str]| starts.iter().any(|start| text.starts_with(start));
    let kind = if starts(&[
        "diff ",
        "index ",
        "--- ",
        "+++ ",
        "similarity ",
        "rename ",
        "new file",
    ]) || starts(&["deleted file", "old mode", "new mode", "\\ "])
    {
        Kind::Comment
    } else if starts(&["@@"]) {
        Kind::Function
    } else if starts(&["+", ">"]) {
        Kind::Inserted
    } else if starts(&["-", "<"]) {
        Kind::Deleted
    } else {
        return;
    };
    add(spans, 0..text.len(), kind);
}
