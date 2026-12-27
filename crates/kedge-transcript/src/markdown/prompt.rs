//! What somebody has written for an agent. It looks as in the editor: as Markdown whose marks stay
//! there, but are quiet.
//!
//! People paste logs and scripts into their prompts. Without its marks, `__init__` would look like
//! something else, a comment in a script would be a title, and nobody could see how lines are
//! indented. This way, what's shown is what was sent.

use kedge_highlight::{Language, State};

use super::lines::{self, Start};
use crate::{code, rich::Rich};

/// A few lines of a prompt, without the last line end.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: Rich,
    /// Its first line started in the piece before.
    pub continues: bool,
    /// If it's in a block of code: whether it's the first and the last piece of that.
    pub code: Option<(bool, bool)>,
}

/// Everything of a prompt. There's always at least one piece.
pub fn pieces(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for Part {
        text,
        is_code,
        has_end,
    } in parts(text)
    {
        let cuts = code::cut(text, Some(Language::Markdown), State::default(), false);
        let last = cuts.len() - 1;
        for (index, cut) in cuts.into_iter().enumerate() {
            let (is_first, is_last) = (index == 0, index == last);
            let mut text = cut.piece.text;
            if is_code {
                // Only what's between the two lines with the backticks is code.
                let whole = text.text().len();
                let first = text.text().find('\n').unwrap_or(whole);
                let last = text.text().rfind('\n').map_or(0, |end| end + 1);
                text.make_quiet(0..if is_first { first } else { 0 });
                text.make_quiet(if is_last && has_end { last } else { whole }..whole);
            } else {
                text.format();
            }
            pieces.push(Piece {
                text,
                continues: cut.piece.continues,
                code: is_code.then_some((is_first, is_last)),
            });
        }
    }
    pieces
}

/// A block of code, with the lines that surround it, or everything between two of them.
struct Part<'a> {
    text: &'a str,
    is_code: bool,
    /// The end of the block is there.
    has_end: bool,
}

fn parts(text: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut fence = None;
    let (mut start, mut at) = (0, 0);
    for line in text.split('\n') {
        let end = at + line.len();
        // It can be in a list, too.
        let line = line.trim_start();
        match (fence, lines::start(line)) {
            (None, Start::Fence { mark, length, .. }) => {
                if at > start {
                    parts.push(Part {
                        text: &text[start..at - 1],
                        is_code: false,
                        has_end: true,
                    });
                }
                (start, fence) = (at, Some((mark, length)));
            }
            (Some((mark, length)), _) if lines::ends_fence(line, mark, length) => {
                parts.push(Part {
                    text: &text[start..end],
                    is_code: true,
                    has_end: true,
                });
                (start, fence) = (end + 1, None);
            }
            _ => {}
        }
        at = end + 1;
    }
    if let Some(rest) = text.get(start..) {
        parts.push(Part {
            text: rest,
            is_code: fence.is_some(),
            has_end: false,
        });
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rich::Style;

    /// Each piece with its styles: `~` is quiet, `b` bold, `i` italic, `c` code and `l` a link.
    fn show(text: &str) -> Vec<String> {
        let show = |piece: &Piece| {
            let text = piece.text.text();
            let mut shown = String::from(match piece.code {
                Some((is_first, is_last)) => match (is_first, is_last) {
                    (true, true) => "[]",
                    (true, false) => "[",
                    (false, true) => "]",
                    (false, false) => "|",
                },
                None => "",
            });
            let mut before = Style::default();
            for (at, char) in text.char_indices() {
                let style = Style {
                    kind: None,
                    ..piece.text.style_at(at)
                };
                if style != before {
                    shown.push_str(if before == Style::default() { "" } else { "}" });
                    let names = [
                        (style.quiet, '~'),
                        (style.bold, 'b'),
                        (style.italic, 'i'),
                        (style.code, 'c'),
                        (style.link, 'l'),
                    ];
                    let names = names.iter().filter(|(has, _)| *has).map(|(_, name)| *name);
                    let names: String = names.collect();
                    if !names.is_empty() {
                        shown.push_str(&format!("{{{names}:"));
                    }
                    before = style;
                }
                shown.push(char);
            }
            shown + if before == Style::default() { "" } else { "}" }
        };
        pieces(text).iter().map(show).collect()
    }

    #[test]
    fn marks_stay_and_are_quiet() {
        for (text, expected) in [
            ("", vec![""]),
            ("Fix it.\nAnd that.", vec!["Fix it.\nAnd that."]),
            (
                "a **b** _c_ `d` ***e***",
                vec!["a {~:**}{b:b}{~:**} {~:_}{i:c}{~:_} {~c:`}{c:d}{~c:`} {~:***}{b:e}{~:***}"],
            ),
            (
                "# Title\n- one\n  1. **two**",
                vec!["{~:#}{b: Title}\n{~:-} one\n  {~:1.} {~:**}{b:two}{~:**}"],
            ),
            ("**https://a.b/c**", vec!["{~:**}{bl:https://a.b/c}{~:**}"]),
            // Nothing of a log changes.
            (
                "  File \"a/__init__.py\"\n    foo * bar\n\n\n\t| x |",
                vec!["  File \"a/{~:__}{b:init}{~:__}.py\"\n    foo * bar\n\n\n    | x |"],
            ),
            (
                "Run\n```sh\n# all\n**x**\n```\nplease",
                vec!["Run", "[]{~:```sh}\n# all\n**x**\n{~:```}", "please"],
            ),
            ("```\nopen", vec!["[]{~:```}\nopen"]),
            (
                "- a\n  ~~~\n  b\n  ~~~",
                vec!["{~:-} a", "[]{~:  ~~~}\n  b\n{~:  ~~~}"],
            ),
        ] {
            assert_eq!(show(text), expected, "{text:?}");
        }
    }

    #[test]
    fn what_was_written_can_be_copied() {
        let code: String = (0..100).map(|line| format!("\tline {line}\n")).collect();
        let text = format!("See **this**:\n\n```\n{code}```\n\nand\n- more\n\n```\nx");
        let pieces = pieces(&text);
        let edges: Vec<_> = pieces.iter().map(|piece| piece.code).collect();
        let (first, middle, last) = (
            Some((true, false)),
            Some((false, false)),
            Some((false, true)),
        );
        assert_eq!(edges, [None, first, middle, last, None, Some((true, true))]);
        let sources: Vec<&str> = pieces.iter().map(|piece| piece.text.source()).collect();
        assert_eq!(sources.join("\n"), text);
    }
}
