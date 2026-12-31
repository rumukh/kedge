//! Code and outputs, cut into pieces that are small enough to be shown quickly.
//!
//! Where one piece ends only depends on what's before that. So text that grows at its end only
//! changes the last piece.

use std::ops::Range;

use sepulkit_highlight::{Language, Span, State};

use crate::rich::Rich;

const MOST_LINES: usize = 40;

/// No line starts after this many bytes.
const MOST_BYTES: usize = 4_000;

/// Even within a line, a piece has no more bytes than this.
const LIMIT: usize = 6_000;

/// A few lines, without the last line end.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: Rich,
    /// Its first line started in the piece before.
    pub continues: bool,
}

/// A piece, and what's needed to look at it again when there's more.
#[derive(Clone, Debug)]
pub struct Cut {
    pub piece: Piece,
    /// Where it is in the whole text.
    pub range: Range<usize>,
    /// What the lines before mean for its colours.
    pub state: State,
}

/// Cuts a text that has no line end at its end. `state` is what the lines before it mean. There's
/// always at least one piece.
pub fn cut(text: &str, language: Option<Language>, mut state: State, continues: bool) -> Vec<Cut> {
    let mut cuts = Vec::new();
    let mut continues = continues;
    let mut start = 0;
    loop {
        let (length, next) = first(&text[start..]);
        let range = start..start + length;
        let (piece, after) = piece(&text[range.clone()], language, state, continues);
        cuts.push(Cut {
            piece,
            range: range.clone(),
            state,
        });
        let Some(next) = next else {
            return cuts;
        };
        state = after;
        start += next;
        continues = start == range.end;
    }
}

/// Everything of a text that has the size of one piece or more.
pub fn pieces(text: &str, language: Option<Language>) -> Vec<Piece> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let cuts = cut(text, language, State::default(), false);
    cuts.into_iter().map(|cut| cut.piece).collect()
}

/// The same for something that isn't code. `spans` are places in `text`, in order.
pub fn pieces_with(text: &str, spans: &[Span]) -> Vec<Piece> {
    let mut spans = spans.iter().cloned().peekable();
    let cuts = cut(text, None, State::default(), false).into_iter();
    let pieces = cuts.map(|cut| {
        let Range { start, end } = cut.range;
        let mut inside = Vec::new();
        while let Some(span) = spans.peek()
            && span.range.start < end
        {
            let place = |at: usize| at.clamp(start, end) - start;
            inside.push(Span {
                range: place(span.range.start)..place(span.range.end),
                kind: span.kind,
            });
            if span.range.end > end {
                break;
            }
            spans.next();
        }
        Piece {
            text: Rich::code(&text[start..end], &inside),
            continues: cut.piece.continues,
        }
    });
    pieces.collect()
}

/// How long the first piece is, and where the next one starts.
fn first(text: &str) -> (usize, Option<usize>) {
    // Looking further would take a lot of time if there are many pieces without a line end.
    let near = &text[..text.floor_char_boundary(LIMIT + 1)];
    let mut at = 0;
    for _ in 0..MOST_LINES {
        let end = match near[at..].find('\n') {
            Some(end) => at + end,
            None if text.len() <= LIMIT => return (text.len(), None),
            None => {
                let end = text.floor_char_boundary(LIMIT);
                return (end, Some(end));
            }
        };
        at = end + 1;
        if at >= MOST_BYTES {
            break;
        }
    }
    (at - 1, Some(at))
}

fn piece(
    text: &str,
    language: Option<Language>,
    mut state: State,
    continues: bool,
) -> (Piece, State) {
    let mut spans = Vec::new();
    if let Some(language) = language {
        let mut start = 0;
        for line in text.split('\n') {
            let first = spans.len();
            state = language.line(line, state, &mut spans);
            for span in &mut spans[first..] {
                span.range = start + span.range.start..start + span.range.end;
            }
            start += line.len() + 1;
        }
    }
    let text = Rich::code(text, &spans);
    (Piece { text, continues }, state)
}

#[cfg(test)]
mod tests {
    use sepulkit_highlight::Kind;

    use super::*;

    fn whole(cuts: &[Cut]) -> String {
        let mut whole = String::new();
        for (index, cut) in cuts.iter().enumerate() {
            if index > 0 && !cut.piece.continues {
                whole.push('\n');
            }
            whole.push_str(cut.piece.text.source());
        }
        whole
    }

    #[test]
    fn nothing_gets_lost() {
        let long = "ü".repeat(20_000);
        let lines: String = (0..200).map(|line| format!("line {line}\n")).collect();
        for text in [
            "",
            "a",
            "a\n\nb",
            "\n",
            &long,
            &lines,
            &format!("a\n{long}\nb\n{lines}"),
        ] {
            let cuts = cut(text, None, State::default(), false);
            assert_eq!(whole(&cuts), text);
            for cut in &cuts {
                assert_eq!(cut.piece.text.source(), &text[cut.range.clone()]);
                assert!(cut.range.len() <= LIMIT);
            }
        }
    }

    #[test]
    fn styles_go_on_in_the_next_piece() {
        let text = format!("name: {}\nother: x", "y".repeat(LIMIT));
        let span = |range: Range<usize>| Span {
            range,
            kind: Kind::Property,
        };
        let end = text.len();
        let pieces = pieces_with(
            &text,
            &[span(0..4), span(10..end - 8), span(end - 8..end - 3)],
        );
        let styles = |piece: &Piece| -> Vec<Range<usize>> {
            let styles = piece.text.styles().iter();
            styles.map(|(range, _)| range.clone()).collect()
        };
        assert_eq!(styles(&pieces[0]), [0..4, 10..LIMIT]);
        assert_eq!(pieces[1].text.text(), "yyyyyy\nother: x");
        assert_eq!(styles(&pieces[1]), [0..7, 7..12]);
        assert!(pieces[1].continues);
    }

    #[test]
    fn growing_text_only_changes_the_last_piece() {
        let mut text = String::new();
        for line in 0..120 {
            text.push_str(&format!("let a{line} = \"{}\";\n", "x".repeat(line * 3)));
        }
        text.push_str(&"y".repeat(9_000));
        let rust = Some(Language::Rust);
        let mut before: Vec<Cut> = Vec::new();
        for end in (0..=text.len()).step_by(97) {
            let cuts = cut(&text[..end], rust, State::default(), false);
            let closed = before.len().saturating_sub(1);
            for (old, new) in before[..closed].iter().zip(&cuts) {
                assert_eq!(old.piece, new.piece);
            }
            // The last one can be looked at alone.
            if let Some(last) = before.last() {
                let start = last.range.start;
                let rest = cut(&text[start..end], rust, last.state, last.piece.continues);
                let rest: Vec<&Piece> = rest.iter().map(|cut| &cut.piece).collect();
                let all: Vec<&Piece> = cuts[closed..].iter().map(|cut| &cut.piece).collect();
                assert_eq!(rest, all);
            }
            before = cuts;
        }
    }

    #[test]
    fn a_comment_goes_on_in_the_next_piece() {
        let text = format!("/*\n{}*/ let", "a\n".repeat(60));
        let pieces = pieces(&text, Some(Language::Rust));
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[1].text.style_at(0).kind, Some(Kind::Comment));
        let end = pieces[1].text.text().len() - 1;
        assert_eq!(pieces[1].text.style_at(end).kind, Some(Kind::Keyword));
    }
}
