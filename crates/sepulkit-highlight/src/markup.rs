//! Tags, as in HTML, XML and JSX.

use crate::{
    Inside, Kind, Language, Place, Spans, State, add, guest,
    scan::{Scan, is_word},
};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tags {
    /// `{…}` in them is code.
    InCode,
    InText,
}

/// Goes behind `<name` or `</name`. Returns whether it's the end of an element.
pub(crate) fn open(scan: &mut Scan, spans: &mut Spans) -> bool {
    let start = scan.at;
    scan.at += 1;
    let is_end = scan.take("/");
    let _ = scan.take("!") || scan.take("?");
    scan.skip_while(is_name);
    add(spans, start..scan.at, Kind::Tag);
    is_end
}

fn is_name(byte: u8) -> bool {
    is_word(byte) || matches!(byte, b'-' | b':' | b'.' | b'@' | b'#' | b'*')
}

/// Goes on inside a tag, up to its end, some code in it, or the end of the line. Returns true if
/// the text of the element starts here.
pub(crate) fn tag(scan: &mut Scan, place: &mut Place, spans: &mut Spans, tags: Tags) -> bool {
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        if let Inside::TagValue { quote } = place.inside {
            scan.skip_while(|byte| byte != quote);
            if !scan.is_done() {
                scan.at += 1;
                place.inside = Inside::Tag;
            }
            add(spans, start..scan.at, Kind::String);
            continue;
        }
        match byte {
            b'>' => {
                scan.at += 1;
                add(spans, start..scan.at, Kind::Tag);
                place.inside = Inside::Nothing;
                return true;
            }
            b'/' | b'?' if scan.peek(1) == Some(b'>') => {
                scan.at += 2;
                add(spans, start..scan.at, Kind::Tag);
                place.inside = Inside::Nothing;
                return false;
            }
            b'"' | b'\'' => {
                scan.at += 1;
                add(spans, start..scan.at, Kind::String);
                place.inside = Inside::TagValue { quote: byte };
            }
            b'{' if tags == Tags::InCode => {
                scan.at += 1;
                if place.inserts.push(None) {
                    place.inside = Inside::Nothing;
                    return false;
                }
            }
            _ if is_name(byte) => {
                scan.skip_while(is_name);
                add(spans, start..scan.at, Kind::Attribute);
            }
            _ => scan.skip_char(),
        }
    }
    false
}

/// A page that can have scripts and styles in it, or XML if `is_page` is false.
pub(crate) fn line(text: &str, state: &mut State, spans: &mut Spans, is_page: bool) {
    let mut scan = Scan::new(text);
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        match (state.place.inside, state.guest) {
            (Inside::Comment { .. }, _) => comment(&mut scan, &mut state.place, spans),
            (Inside::Tag | Inside::TagValue { .. }, _) => {
                let tags = Tags::InText;
                if !tag(&mut scan, &mut state.place, spans, tags)
                    && state.place.inside == Inside::Nothing
                {
                    // It has ended with `/>`, so it's empty.
                    state.guest = None;
                }
            }
            (_, Some((language, mut place))) => {
                let end = match language {
                    Language::Css => "</style",
                    _ => "</script",
                };
                let rest = scan.rest();
                let end = find_ignoring_case(rest, end);
                let code = &rest[..end.unwrap_or(rest.len())];
                guest(language, &mut place, code, start, spans);
                scan.at += code.len();
                state.guest = match end {
                    Some(_) => None,
                    None => Some((language, place)),
                };
                if end.is_some() {
                    open(&mut scan, spans);
                    state.place.inside = Inside::Tag;
                }
            }
            _ if scan.take("<!--") => {
                add(spans, start..scan.at, Kind::Comment);
                state.place.inside = Inside::Comment { depth: 1 };
            }
            _ if byte == b'<' && scan.peek(1).is_some_and(is_start_of_tag) => {
                let is_end = open(&mut scan, spans);
                state.place.inside = Inside::Tag;
                let name = &text[start + 1..scan.at];
                state.guest = match is_page && !is_end {
                    true if name.eq_ignore_ascii_case("script") => {
                        Some((Language::TypeScript, Place::default()))
                    }
                    true if name.eq_ignore_ascii_case("style") => {
                        Some((Language::Css, Place::default()))
                    }
                    _ => None,
                };
            }
            _ if byte == b'&' => {
                scan.at += 1;
                scan.skip_while(|byte| byte == b'#' || byte.is_ascii_alphanumeric());
                if scan.take(";") {
                    add(spans, start..scan.at, Kind::Escape);
                }
            }
            _ => {
                scan.skip_char();
                scan.skip_while(|byte| byte != b'<' && byte != b'&');
            }
        }
    }
    if state.place.inside == Inside::Nothing
        && let Some((language, place)) = &mut state.guest
        && text.is_empty()
    {
        guest(*language, place, "", 0, spans);
    }
}

fn is_start_of_tag(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || matches!(byte, b'/' | b'!' | b'?' | b'_')
}

/// Up to `-->`.
pub(crate) fn comment(scan: &mut Scan, place: &mut Place, spans: &mut Spans) {
    let start = scan.at;
    match scan.rest().find("-->") {
        Some(end) => {
            scan.at += end + 3;
            place.inside = Inside::Nothing;
        }
        None => scan.skip_rest(),
    }
    add(spans, start..scan.at, Kind::Comment);
}

fn find_ignoring_case(text: &str, what: &str) -> Option<usize> {
    let mut windows = text.as_bytes().windows(what.len());
    windows.position(|window| window.eq_ignore_ascii_case(what.as_bytes()))
}
