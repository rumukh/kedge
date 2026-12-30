//! What somebody has written for an agent. It looks as in the editor: as Markdown whose marks stay
//! there, but are quiet.
//!
//! People paste logs and scripts into their prompts. Without its marks, `__init__` would look like
//! something else, a comment in a script would be a title, and nobody could see how lines are
//! indented. This way, what's shown is what was sent.

use std::{borrow::Cow, ops::Range};

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};
use sepulkit_highlight::{Language, State};

use crate::{code, rich::Rich, sentence};

/// What comes after this many bytes of a line says nothing about blocks, but it would take time to
/// look at it.
const LONG_LINE: usize = 4_000;

/// A few lines of a prompt, without the last line end.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub text: Rich,
    /// Where it is in the prompt.
    pub range: Range<usize>,
    /// Its first line started in the piece before.
    pub continues: bool,
    /// If it's in a block of code: whether it's the first and the last piece of that.
    pub code: Option<(bool, bool)>,
}

/// Everything of a prompt. There's always at least one piece. `stops` are places in there, in order.
/// After a line with one of them, something else begins a new piece, but a block of code stays as it
/// is.
pub fn pieces(text: &str, stops: &[usize]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for Part {
        start,
        text,
        is_code,
        has_end,
    } in parts(text, stops)
    {
        let cuts = match is_code {
            true => code::pieces(text, Some(Language::Markdown)),
            false => ordinary(text),
        };
        let last = cuts.len() - 1;
        let mut end = start;
        for (index, piece) in cuts.into_iter().enumerate() {
            let (is_first, is_last) = (index == 0, index == last);
            let mut text = piece.text;
            // Between two lines, there's the end of the first one.
            let start = end + usize::from(!is_first && !piece.continues);
            end = start + text.source().len();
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
                range: start..end,
                continues: piece.continues,
                code: is_code.then_some((is_first, is_last)),
            });
        }
    }
    pieces
}

/// The same for what Sepulkit says, such as how a command has ended. Nobody has typed the marks in its
/// first line, so they aren't shown. The rest is what a program has printed.
pub fn with_output(text: &str) -> Vec<Piece> {
    let (first, output) = match text.split_once('\n') {
        Some((first, output)) => (first, Some(output)),
        None => (text, None),
    };
    let mut all = match first.len() {
        0..=LONG_LINE => vec![Piece {
            text: about_command(first),
            range: 0..first.len(),
            continues: false,
            code: None,
        }],
        _ => pieces(first, &[]),
    };
    let Some(output) = output else {
        return all;
    };
    let cuts = code::pieces(output, None);
    let last = cuts.len() - 1;
    let mut end = first.len();
    all.extend(cuts.into_iter().enumerate().map(|(index, piece)| {
        let start = end + usize::from(!piece.continues);
        end = start + piece.text.source().len();
        Piece {
            text: piece.text,
            range: start..end,
            continues: piece.continues,
            code: Some((index == 0, index == last)),
        }
    }));
    all
}

/// A sentence that can have a command at its end. That can have backticks itself.
fn about_command(line: &str) -> Rich {
    let command = line.strip_suffix('`').and_then(|line| line.find('`'));
    let parts = match command {
        Some(start) => vec![
            (sentence::Part::Plain, 0..start),
            (sentence::Part::Code, start..line.len()),
        ],
        None => sentence::parts(line),
    };
    Rich::of_parts(line, parts)
}

/// A block of code, with the lines that surround it, or some lines between two of them.
struct Part<'a> {
    /// Where it is.
    start: usize,
    text: &'a str,
    is_code: bool,
    /// The end of the block is there.
    has_end: bool,
}

fn parts<'a>(text: &'a str, stops: &[usize]) -> Vec<Part<'a>> {
    let part = |range: Range<usize>, code: Option<bool>| Part {
        start: range.start,
        text: &text[range],
        is_code: code.is_some(),
        has_end: code == Some(true),
    };
    let others = |range: Range<usize>| {
        let lines = lines_up_to(text, range, stops).into_iter();
        lines.map(|lines| part(lines, None))
    };
    let mut parts = Vec::new();
    let mut start = 0;
    for (block, has_end) in blocks(text) {
        if block.start > start {
            parts.extend(others(start..block.start - 1));
        }
        start = block.end + 1;
        parts.push(part(block, Some(has_end)));
    }
    if start <= text.len() {
        parts.extend(others(start..text.len()));
    }
    parts
}

/// Cuts a part of a text after each line that has a stop.
fn lines_up_to(text: &str, range: Range<usize>, stops: &[usize]) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut start = range.start;
    for &stop in stops.iter().filter(|stop| **stop <= range.end) {
        // There can be another one in the same line.
        if stop >= start
            && let Some(end) = text[stop..range.end].find('\n')
        {
            parts.push(start..stop + end);
            start = stop + end + 1;
        }
    }
    parts.push(start..range.end);
    parts
}

/// The blocks of code, each with all of its lines, and whether their ends are there. The editor
/// finds them in the same way.
fn blocks(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut masked = masked(text);
    // Below such a line, a block could be the address of a link.
    if masked.contains("]:") {
        masked = masked.replace("]:", "];").into();
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut events = Parser::new_ext(&masked, options).into_offset_iter();
    let mut blocks: Vec<(Range<usize>, bool)> = Vec::new();
    while let Some((event, range)) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) = event else {
            continue;
        };
        let code = events.by_ref().map_while(|(event, range)| match event {
            Event::End(_) => None,
            _ => Some(range.end),
        });
        let code_end = code.last();
        let range = range.start..range.start + text[range].trim_end_matches('\n').len();
        let start = text[..range.start].rfind('\n').map_or(0, |end| end + 1);
        let end = text[range.end..].find('\n');
        let end = end.map_or(text.len(), |end| range.end + end);
        let last = text[..range.end].rfind('\n').map_or(0, |end| end + 1);
        // In a list or a quote, a block can also stop because that does.
        let line = text[last..range.end].trim_end();
        let has_end = last > start
            && code_end.is_none_or(|end| end <= last)
            && (line.ends_with("```") || line.ends_with("~~~"));
        if blocks.last().is_none_or(|(before, _)| before.end < start) {
            blocks.push((start..end, has_end));
        }
    }
    blocks
}

fn masked(text: &str) -> Cow<'_, str> {
    if !text.split('\n').any(|line| line.len() > LONG_LINE) {
        return Cow::Borrowed(text);
    }
    let mut masked = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (line, end) = match line.strip_suffix('\n') {
            Some(line) => (line, "\n"),
            None => (line, ""),
        };
        let kept = line.floor_char_boundary(LONG_LINE);
        masked.push_str(&line[..kept]);
        masked.extend(std::iter::repeat_n('x', line.len() - kept));
        masked.push_str(end);
    }
    Cow::Owned(masked)
}

/// Pieces of what isn't in a block of code.
fn ordinary(text: &str) -> Vec<code::Piece> {
    let mut spans = Vec::new();
    let mut state = State::default();
    let mut start = 0;
    for line in text.split('\n') {
        let first = spans.len();
        state = Language::Markdown.line(line, state, &mut spans);
        // It only looks like the start of a block, such as the line below an error in Python.
        if state.is_in_block() {
            spans.truncate(first);
            state = State::default();
        }
        for span in &mut spans[first..] {
            span.range = start + span.range.start..start + span.range.end;
        }
        start += line.len() + 1;
    }
    code::pieces_with(text, &spans)
}
#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{random::Random, rich::Style};

    fn show(text: &str) -> Vec<String> {
        shown(&pieces(text, &[]))
    }

    /// Each piece with its styles: `~` is quiet, `b` bold, `i` italic, `c` code and `l` a link.
    fn shown(pieces: &[Piece]) -> Vec<String> {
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
        pieces.iter().map(show).collect()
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
            // The block ends where its list or quote does.
            (
                "1. ```sh\n   a\n   ```\n2. **b**\n- ```\n  c\n- d",
                vec![
                    "[]{~:1. ```sh}\n   a\n{~:   ```}",
                    "{~:2.} {~:**}{b:b}{~:**}",
                    "[]{~:- ```}\n  c",
                    "{~:-} d",
                ],
            ),
            (
                "> ```\n> a\n> ```\n**b**",
                vec!["[]{~:> ```}\n> a\n{~:> ```}", "{~:**}{b:b}{~:**}"],
            ),
            // These lines only look like the start of a block. The first is from Python.
            (
                "    return a[\"b\"]\n           ~^^^^^\nKeyError\n\nWhy **that**?",
                vec![
                    "    return a[\"b\"]\n           ~^^^^^\nKeyError\n\nWhy {~:**}{b:that}{~:**}?",
                ],
            ),
            (
                "    json.loads(text)\n    ~~~~~~~~~~^^^^^^\nError: **a**",
                vec!["    json.loads(text)\n    ~~~~~~~~~~^^^^^^\nError: {~:**}{b:a}{~:**}"],
            ),
        ] {
            assert_eq!(show(text), expected, "{text:?}");
        }
    }

    /// Nobody has typed the marks of what Sepulkit says.
    #[test]
    fn a_note_has_no_marks() {
        let long = "`a` ".repeat(LONG_LINE);
        for (text, expected) in [
            (
                "It's gone: `a **b**`\n`c`\n",
                vec!["It's gone: {c:a **b**}", "[]`c`"],
            ),
            // PowerShell uses them, too.
            (
                "It's gone: `echo \"a`nb\"`",
                vec!["It's gone: {c:echo \"a`nb\"}"],
            ),
            ("`a` and `b`.", vec!["{c:a} and {c:b}."]),
            ("Only ` one\n\n", vec!["Only ` one", "[]"]),
        ] {
            let pieces = with_output(text);
            assert_eq!(shown(&pieces), expected, "{text:?}");
            let sources = pieces.iter().map(|piece| piece.text.source());
            let source = sources.collect::<Vec<_>>().join("\n");
            assert_eq!(source, text.strip_suffix('\n').unwrap_or(text));
        }
        assert!(with_output(&long).len() > 1);
    }

    #[test]
    fn nothing_gets_lost() {
        let parts = [
            "\n", "\n", "\n\n", "```", "~~~~", "```sh", "- ", "1. ", "> ", "  ", "    ", "\t", "a",
            "**b**", "`c`", "[a]:", "<!--", "-->", "<pre>", "| a |", "---", "ü", "\u{2028}",
        ];
        let mut random = Random(7);
        for _ in 0..3_000 {
            let count = random.below(40);
            let text: String = (0..count)
                .map(|_| parts[random.below(parts.len())])
                .collect();
            let mut stops: Vec<usize> = (0..random.below(4))
                .map(|_| text.floor_char_boundary(random.below(text.len() + 1)))
                .collect();
            stops.sort_unstable();
            let mut written = String::new();
            let pieces = pieces(&text, &stops);
            for (index, piece) in pieces.iter().enumerate() {
                if index > 0 && !piece.continues {
                    written.push('\n');
                }
                assert_eq!(piece.range.start, written.len());
                written.push_str(piece.text.source());
                assert_eq!(piece.range.end, written.len());
            }
            assert_eq!(written, text);
            // Nothing comes between a stop and the end of its line, except in a block of code.
            for stop in stops {
                let piece = pieces.iter().find(|piece| piece.range.end >= stop).unwrap();
                let rest = &text[stop..piece.range.end];
                assert!(piece.code.is_some() || !rest.contains('\n'), "{rest:?}");
            }
        }
    }

    /// People paste whole logs. If the time grew with the square of the length, this would take
    /// minutes.
    #[test]
    fn a_long_prompt_is_ready_soon() {
        for part in [
            "2026-12-27 12:00:00 INFO  [main] a.b.c - Request <1234> took 12 ms (ok)\n",
            "```\nx\n```\n",
            "- ```\n",
            "> > > > > a\n",
            "*a _b ",
            "[[a](",
            "`a ``b ```c\n",
            "<!-- <a <b\n",
            "~~~~^^^^\n    ~~~~\n",
        ] {
            let text = part.repeat(100_000 / part.len());
            let start = Instant::now();
            pieces(&text, &[]);
            let took = start.elapsed();
            assert!(took < Duration::from_secs(10), "{part:?} took {took:?}");
        }
    }

    #[test]
    fn what_was_written_can_be_copied() {
        let code: String = (0..100).map(|line| format!("\tline {line}\n")).collect();
        let text = format!("See **this**:\n\n```\n{code}```\n\nand\n- more\n\n```\nx");
        let pieces = pieces(&text, &[]);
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
