//! Text can come from anywhere, so nothing in it may be a problem.

use std::time::{Duration, Instant};

use sepulkit_highlight::{Language, Lines, State};

/// Repeatable random numbers.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }
}

/// Everything that means something in at least one language.
const PIECES: &[&str] = &[
    "\"",
    "'",
    "`",
    "\"\"\"",
    "'''",
    "```",
    "~~~",
    "/",
    "//",
    "/*",
    "*/",
    "<!--",
    "-->",
    "#",
    "#=",
    "=#",
    "--",
    "--[[",
    "]]",
    "[[",
    "[=[",
    "]=]",
    "{-",
    "-}",
    "<#",
    "#>",
    "@\"",
    "\"@",
    "@'",
    "'@",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "<",
    ">",
    "</",
    "/>",
    "<a",
    "<script>",
    "</script>",
    "<style>",
    "</style>",
    "${",
    "#{",
    "\\(",
    "$(",
    "{{",
    "}}",
    "$",
    "$name",
    "@",
    "@name",
    ":",
    "::",
    ":name",
    "=",
    "|",
    ">",
    ";",
    ",",
    ".",
    "..",
    "->",
    "=>",
    "-",
    "--name",
    "%",
    "%a%",
    "!",
    "?",
    "&",
    "&amp;",
    "\\",
    "\\n",
    "\\u{1F600}",
    "\\x",
    "<<END",
    "END",
    "<<-'X'",
    "<<~A",
    "r#\"",
    "\"#",
    "r\"",
    "b'",
    "R\"x(",
    ")x\"",
    "f\"",
    "0x1F",
    "1.5e-3",
    "1'000",
    "fn",
    "class",
    "if",
    "true",
    "SELECT",
    "MAX",
    "Name",
    "name",
    "ä",
    "日本",
    "😀",
    "\u{202e}",
    "\t",
    " ",
    "  ",
    "- ",
    "* ",
    "**",
    "_",
    "key: ",
    "|",
    "http://a.b",
    "](",
    "rem ",
    "PS> ",
    "\u{0}",
    "\u{1b}[31m",
];

fn random_line(random: &mut Random) -> String {
    let count = random.below(12);
    (0..count)
        .map(|_| PIECES[random.below(PIECES.len())])
        .collect()
}

#[test]
fn spans_are_always_in_order_and_inside_the_line() {
    let mut random = Random(1);
    for language in Language::ALL {
        let mut state = State::default();
        for _ in 0..3_000 {
            let line = random_line(&mut random);
            let mut spans = Vec::new();
            state = language.line(&line, state, &mut spans);
            let mut at = 0;
            for span in &spans {
                let is_fine = at <= span.range.start && span.range.start < span.range.end;
                assert!(is_fine, "{language:?}: {line:?} {spans:?}");
                // Fails between the bytes of a character, and behind the end.
                assert!(line.get(span.range.clone()).is_some(), "{line:?}");
                at = span.range.end;
            }
        }
    }
}

#[test]
fn after_an_edit_everything_is_as_if_it_was_new() {
    let mut random = Random(2);
    for language in Language::ALL {
        let mut text: Vec<String> = (0..20).map(|_| random_line(&mut random)).collect();
        let mut lines = Lines::new(language, text.iter().map(String::as_str));
        for _ in 0..200 {
            let start = random.below(text.len() + 1);
            let end = start + random.below((text.len() - start).min(4) + 1);
            let new: Vec<String> = (0..random.below(4))
                .map(|_| random_line(&mut random))
                .collect();
            let count = new.len();
            text.splice(start..end, new);
            lines.change(start..end, count, |line| &text[line]);

            let fresh = Lines::new(language, text.iter().map(String::as_str));
            assert_eq!(lines.len(), fresh.len());
            for line in 0..text.len() {
                assert_eq!(
                    lines.spans(line),
                    fresh.spans(line),
                    "{language:?}: {text:?}"
                );
            }
        }
    }
}

/// Work that grows faster than the text would take much longer than this.
#[test]
fn endless_lines_dont_take_long() {
    let time = |language: Language, line: &str| {
        let start = Instant::now();
        let state = language.line(line, State::default(), &mut Vec::new());
        language.line(line, state, &mut Vec::new());
        start.elapsed()
    };
    for language in Language::ALL {
        for piece in PIECES {
            for piece in [format!("{piece} "), (*piece).to_owned()] {
                let line = piece.repeat(8_000 / piece.len());
                // The computer may be busy with something else for a moment.
                let is_fast = (0..5).any(|_| time(language, &line) < Duration::from_millis(60));
                assert!(is_fast, "{language:?}: {piece:?}");
            }
        }
    }
}
