//! Markdown as somebody writes it, with the code in it.

use crate::{
    Inside, Kind, Language, Place, Spans, State, add, guest, markup,
    scan::{Scan, is_space, is_word},
};

pub(crate) fn line(text: &str, state: &mut State, spans: &mut Spans) {
    let rest = text.trim_start();
    let indent = text.len() - rest.len();
    if let Inside::Fence { mark, length } = state.place.inside {
        if is_end_of_fence(rest, mark, length) {
            *state = State::default();
            return add(spans, indent..text.len(), Kind::Code);
        }
        if let Some((language, mut place)) = state.guest {
            guest(language, &mut place, text, 0, spans);
            state.guest = Some((language, place));
        }
        return;
    }
    let mut scan = Scan::new(text);
    if let Inside::Comment { .. } = state.place.inside {
        markup::comment(&mut scan, &mut state.place, spans);
        return inline(&mut scan, state, spans);
    }
    scan.at = indent;
    // Quotes and lists can have anything in them.
    loop {
        let start = scan.at;
        let digits = scan.skip_while(|byte| byte.is_ascii_digit()).len();
        let is_marker = match scan.byte() {
            Some(b'>') if digits == 0 => true,
            Some(b'-' | b'*' | b'+') if digits == 0 => scan.peek(1).is_none_or(is_space),
            Some(b'.' | b')') if (1..10).contains(&digits) => scan.peek(1).is_none_or(is_space),
            _ => false,
        };
        if !is_marker || is_rule(&text[start..]) {
            scan.at = start;
            break;
        }
        scan.at += 1;
        add(spans, start..scan.at, Kind::Attribute);
        scan.skip_spaces();
    }
    let start = scan.at;
    let rest = scan.rest();
    let marks = |mark: char| rest.len() - rest.trim_start_matches(mark).len();
    if is_rule(rest) {
        return add(spans, start..text.len(), Kind::Attribute);
    }
    if (1..=6).contains(&marks('#')) && rest[marks('#')..].starts_with([' ', '\t']) {
        return add(spans, start..text.len(), Kind::Heading);
    }
    for mark in ['`', '~'] {
        let length = marks(mark);
        if length < 3 || (mark == '`' && rest[length..].contains('`')) {
            continue;
        }
        add(spans, start..text.len(), Kind::Code);
        let language = Language::named(&rest[length..]);
        state.place.inside = Inside::Fence {
            mark: mark as u8,
            length: u8::try_from(length).unwrap_or(u8::MAX),
        };
        state.guest = language
            // Markdown in Markdown would need two states.
            .filter(|language| !language.has_guests())
            .map(|language| (language, Place::default()));
        return;
    }
    inline(&mut scan, state, spans);
}

/// `---`, `***` and the like.
fn is_rule(rest: &str) -> bool {
    let mut marks = rest.bytes().filter(|byte| !is_space(*byte));
    let Some(first) = marks.next().filter(|first| b"-*_".contains(first)) else {
        return false;
    };
    let mut count = 1;
    marks.all(|mark| {
        count += 1;
        mark == first
    }) && count >= 3
}

fn is_end_of_fence(rest: &str, mark: u8, length: u8) -> bool {
    let rest = rest.trim_end();
    rest.len() >= usize::from(length) && rest.bytes().all(|byte| byte == mark)
}

fn inline(scan: &mut Scan, state: &mut State, spans: &mut Spans) {
    // If something has no end once, it won't have one later either.
    let mut endless: Vec<&str> = Vec::new();
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        match byte {
            b'\\' => {
                scan.at += 1;
                scan.skip_char();
            }
            b'`' => {
                let marks = scan.skip_while(|byte| byte == b'`');
                if endless.contains(&marks) {
                    continue;
                }
                match find_run(scan.rest(), marks) {
                    Some(end) => {
                        scan.at += end + marks.len();
                        add(spans, start..scan.at, Kind::Code);
                    }
                    None => endless.push(marks),
                }
            }
            b'*' | b'_' => {
                let marks = scan.skip_while(|it| it == byte);
                let before = scan.text[..start].bytes().last();
                let is_start = scan.byte().is_some_and(|next| !is_space(next))
                    && !(byte == b'_' && before.is_some_and(is_word));
                if !is_start || marks.len() > 3 || endless.contains(&marks) {
                    continue;
                }
                match end_of_emphasis(scan.rest(), marks) {
                    Some(end) => {
                        scan.at += end;
                        let kind = match marks.len() {
                            1 => Kind::Emphasis,
                            _ => Kind::Strong,
                        };
                        add(spans, start..scan.at, kind);
                    }
                    None => endless.push(marks),
                }
            }
            b']' if scan.peek(1) == Some(b'(') => {
                scan.at += 2;
                let link = scan.at;
                scan.skip_while(|byte| byte != b')' && !is_space(byte));
                add(spans, link..scan.at, Kind::Link);
            }
            b'<' if scan.starts_with("<!--") => {
                state.place.inside = Inside::Comment { depth: 1 };
                markup::comment(scan, &mut state.place, spans);
            }
            b'h' if scan.starts_with("https://") || scan.starts_with("http://") => {
                scan.skip_while(|byte| !is_space(byte) && !b"<>)]\"'`".contains(&byte));
                add(spans, start..scan.at, Kind::Link);
            }
            _ => {
                scan.skip_char();
                // `h` can only start a link at the start of a word.
                if is_word(byte) {
                    scan.skip_while(|byte| is_word(byte) && byte != b'_');
                }
            }
        }
    }
}

/// Finds exactly these backticks, and not more of them.
fn find_run(rest: &str, marks: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = rest[from..].find('`') {
        let start = from + at;
        let length = rest[start..]
            .bytes()
            .take_while(|byte| *byte == b'`')
            .count();
        if length == marks.len() {
            return Some(start);
        }
        from = start + length;
    }
    None
}

/// Behind the marks that end what these have started.
fn end_of_emphasis(rest: &str, marks: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = rest[from..].find(marks) {
        let start = from + at;
        let end = start + marks.len();
        let is_end = rest[..start]
            .bytes()
            .last()
            .is_some_and(|byte| !is_space(byte));
        let is_in_word = marks.starts_with('_') && rest[end..].bytes().next().is_some_and(is_word);
        if is_end && !is_in_word {
            return Some(end);
        }
        from = end;
    }
    None
}
