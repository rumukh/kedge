//! CSS, SCSS and Less.

use crate::{
    Inside, Kind, Place, Spans, add,
    scan::{Scan, is_space, is_word},
};

pub(crate) fn line(text: &str, place: &mut Place, spans: &mut Spans) {
    let mut scan = Scan::new(text);
    // Behind the `:` of `name: value;`.
    let mut is_value = false;
    while let Some(byte) = scan.byte() {
        let start = scan.at;
        if let Inside::Comment { .. } = place.inside {
            match scan.rest().find("*/") {
                Some(end) => {
                    scan.at += end + 2;
                    place.inside = Inside::Nothing;
                }
                None => scan.skip_rest(),
            }
            add(spans, start..scan.at, Kind::Comment);
            continue;
        }
        place.inside = Inside::Nothing;
        let next = scan.peek(1);
        let is_name = next.is_some_and(|next| is_word(next) || next == b'-');
        let kind = match byte {
            _ if is_space(byte) => {
                scan.skip_spaces();
                continue;
            }
            b'/' if next == Some(b'*') => {
                scan.at += 2;
                place.inside = Inside::Comment { depth: 1 };
                Kind::Comment
            }
            // Only in SCSS and Less, but in CSS it's a mistake anyway.
            b'/' if next == Some(b'/') && !text[..start].ends_with(':') => {
                scan.skip_rest();
                Kind::Comment
            }
            b'"' | b'\'' => {
                scan.at += 1;
                while scan.byte().is_some_and(|it| it != byte) {
                    scan.at += usize::from(scan.byte() == Some(b'\\'));
                    scan.skip_char();
                }
                scan.at = (scan.at + 1).min(text.len());
                Kind::String
            }
            b'@' if is_name => {
                name(&mut scan);
                Kind::Keyword
            }
            b'!' if is_name => {
                name(&mut scan);
                Kind::Keyword
            }
            b'$' if is_name => {
                name(&mut scan);
                Kind::Variable
            }
            b'-' if next == Some(b'-') => {
                name(&mut scan);
                Kind::Variable
            }
            b'#' if is_name => {
                name(&mut scan);
                match is_value {
                    true => Kind::Number,
                    false => Kind::Attribute,
                }
            }
            b'.' if is_name && !next.is_some_and(|next| next.is_ascii_digit()) => {
                name(&mut scan);
                Kind::Attribute
            }
            b'0'..=b'9' | b'.' | b'+' | b'-' if is_number(&scan) => {
                scan.at += 1;
                scan.number();
                scan.take("%");
                Kind::Number
            }
            _ if is_word(byte) || (byte == b'-' && is_name) => {
                name(&mut scan);
                let rest = scan.rest().trim_start();
                // In `a:hover {`, it isn't the name of a value.
                let is_property = rest.starts_with(':') && !is_value && !is_selector(rest);
                if scan.byte() == Some(b'(') {
                    Kind::Function
                } else if is_property {
                    is_value = true;
                    Kind::Property
                } else if is_value {
                    continue;
                } else {
                    Kind::Tag
                }
            }
            _ => {
                is_value = is_value && !matches!(byte, b';' | b'{' | b'}');
                scan.skip_char();
                continue;
            }
        };
        add(spans, start..scan.at, kind);
    }
}

fn name(scan: &mut Scan) {
    scan.skip_char();
    scan.skip_while(|byte| is_word(byte) || byte == b'-');
}

fn is_number(scan: &Scan) -> bool {
    let digits = scan.rest().trim_start_matches(['+', '-']);
    let digits = digits.strip_prefix('.').unwrap_or(digits);
    digits.starts_with(|first: char| first.is_ascii_digit())
}

fn is_selector(rest: &str) -> bool {
    let end = rest.find([';', '{', '}']);
    end.is_some_and(|end| rest[end..].starts_with('{'))
}
