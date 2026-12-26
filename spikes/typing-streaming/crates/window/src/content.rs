//! Synthetic transcript content: Markdown, Rust code and diffs of many lengths. It is generated
//! from a seed, so every run shows the same rows. Nothing comes from a real session.

use gpui_kit::SharedString;

/// One row of the transcript.
#[derive(Clone, Debug)]
pub enum Row {
    Markdown(SharedString),
    /// A unified diff.
    Diff(SharedString),
}

/// What a simulated reply consists of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    EndOfMessage,
    Diff(String),
}

pub fn rows(count: usize) -> Vec<Row> {
    let mut random = Random::new(1);
    (0..count)
        .map(|_| match random.below(100) {
            0..55 => {
                let tokens = random.between(8, 320);
                Row::Markdown(random.markdown(tokens).into())
            }
            55..80 => {
                let lines = random.between(3, 60);
                Row::Markdown(random.code_block(lines).into())
            }
            _ => {
                let hunks = random.between(1, 5);
                Row::Diff(random.diff(hunks).into())
            }
        })
        .collect()
}

/// An endless series of replies, cut into tokens.
pub struct Reply {
    random: Random,
    text: String,
    at: usize,
    message_tokens: (usize, usize),
}

impl Reply {
    /// Each message has between `shortest` and `longest` tokens.
    pub fn new(shortest: usize, longest: usize) -> Self {
        Self {
            random: Random::new(2),
            text: String::new(),
            at: 0,
            message_tokens: (shortest, longest),
        }
    }

    pub fn take(&mut self, tokens: usize) -> Vec<Piece> {
        let mut pieces = vec![Piece::Text(String::new())];
        for _ in 0..tokens {
            if self.at == self.text.len() {
                if !self.text.is_empty() {
                    pieces.push(Piece::EndOfMessage);
                    if self.random.chance(60) {
                        let hunks = self.random.between(1, 4);
                        pieces.push(Piece::Diff(self.random.diff(hunks)));
                    }
                    pieces.push(Piece::Text(String::new()));
                }
                let (shortest, longest) = self.message_tokens;
                let length = self.random.between(shortest, longest);
                self.text = self.random.markdown(length);
                self.at = 0;
            }
            // Real tokens average about four characters.
            let mut end = (self.at + self.random.between(3, 5)).min(self.text.len());
            while !self.text.is_char_boundary(end) {
                end += 1;
            }
            if let Some(Piece::Text(text)) = pieces.last_mut() {
                text.push_str(&self.text[self.at..end]);
            }
            self.at = end;
        }
        pieces.retain(|piece| *piece != Piece::Text(String::new()));
        pieces
    }
}

const WORDS: &[&str] = &[
    "the", "a", "each", "host", "session", "storage", "stream", "window", "editor", "prompt",
    "tool", "call", "result", "model", "request", "retry", "timeout", "buffer", "queue", "event",
    "frame", "layout", "cache", "token", "context", "budget", "writes", "reads", "keeps", "sends",
    "drops", "checks", "waits", "returns", "before", "after", "while", "because", "so", "and",
    "or", "then", "only", "never", "always", "once", "again", "first", "last", "new", "old",
    "small", "large", "slow", "fast", "failed", "pending", "running", "finished", "file", "folder",
    "process", "thread", "message", "record", "index", "version", "change", "test", "build",
    "error", "warning", "state", "machine", "input", "output", "is", "was", "are", "with",
    "without", "from", "into", "between", "it", "this", "that", "one", "two", "still", "now",
];
const NAMES: &[&str] = &[
    "session", "store", "events", "reply", "chunk", "cursor", "limit", "retries", "deadline",
    "journal", "record", "snapshot", "handle", "queue", "budget", "offset", "digest", "window",
    "loader", "policy", "receipt", "worker", "channel", "lease",
];
const TYPES: &[&str] = &[
    "Session", "Store", "Event", "Reply", "Chunk", "Cursor", "Limits", "Journal", "Snapshot",
    "Handle", "Budget", "Digest", "Loader", "Policy", "Receipt", "Worker", "Lease",
];
/// Text that needs fallback fonts, as real replies do.
const OTHER_SCRIPTS: &[&str] = &[
    "Готово, тесты прошли.",
    "完了しました。",
    "✅ Passed, 🚧 still open.",
    "Größe geprüft → alles in Ordnung.",
];

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn between(&mut self, low: usize, high: usize) -> usize {
        low + self.below(high - low + 1)
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    /// Markdown of roughly `tokens` tokens.
    fn markdown(&mut self, tokens: usize) -> String {
        let mut text = String::new();
        while text.len() < tokens * 4 {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            match self.below(100) {
                0..52 => {
                    for _ in 0..self.between(1, 4) {
                        self.sentence(&mut text);
                        text.push(' ');
                    }
                    text.pop();
                }
                52..68 => self.list(&mut text, |_| "- ".into()),
                68..76 => self.list(&mut text, |ix| format!("{}. ", ix + 1)),
                76..83 => {
                    text.push_str(if self.chance(50) { "## " } else { "### " });
                    self.words(&mut text, 4);
                }
                83..94 => {
                    let lines = self.between(3, 18);
                    text.push_str(&self.code_block(lines));
                }
                94..97 => self.table(&mut text),
                _ => text.push_str(self.pick(OTHER_SCRIPTS)),
            }
        }
        text
    }

    fn sentence(&mut self, text: &mut String) {
        let start = text.len();
        for ix in 0..self.between(6, 18) {
            if ix > 0 {
                text.push(' ');
            }
            let word = self.pick(WORDS);
            match self.below(100) {
                0..5 => {
                    let (owner, name) = (self.pick(NAMES), self.pick(NAMES));
                    text.push_str(&format!("`{owner}.{name}()`"));
                }
                5..7 => text.push_str(&format!("**{word}**")),
                7..8 => text.push_str(&format!("*{word}*")),
                8..9 => text.push_str(&format!("[{word}](https://example.com/{word})")),
                _ => text.push_str(word),
            }
        }
        if let Some(first) = text[start..].chars().next()
            && first.is_ascii_lowercase()
        {
            text.replace_range(start..start + 1, &first.to_ascii_uppercase().to_string());
        }
        text.push('.');
    }

    fn words(&mut self, text: &mut String, count: usize) {
        for ix in 0..count {
            if ix > 0 {
                text.push(' ');
            }
            text.push_str(self.pick(WORDS));
        }
    }

    fn list(&mut self, text: &mut String, bullet: impl Fn(usize) -> String) {
        for ix in 0..self.between(2, 7) {
            if ix > 0 {
                text.push('\n');
            }
            text.push_str(&bullet(ix));
            self.sentence(text);
        }
    }

    fn table(&mut self, text: &mut String) {
        text.push_str("| Name | Before | After |\n|---|---:|---:|");
        for _ in 0..self.between(2, 6) {
            let (name, before, after) = (self.pick(NAMES), self.below(900), self.below(900));
            text.push_str(&format!("\n| `{name}` | {before} ms | {after} ms |"));
        }
    }

    fn code_block(&mut self, lines: usize) -> String {
        let mut text = String::from("```rust\n");
        for line in self.code(lines) {
            text.push_str(&line);
            text.push('\n');
        }
        text.push_str("```");
        text
    }

    fn code(&mut self, lines: usize) -> Vec<String> {
        let mut code = Vec::new();
        while code.len() < lines {
            let (function, argument, value) =
                (self.pick(NAMES), self.pick(NAMES), self.pick(NAMES));
            let (kind, result) = (self.pick(TYPES), self.pick(TYPES));
            code.push(format!(
                "pub fn {function}_{value}({argument}: &{kind}, limit: usize) -> Result<{result}> {{"
            ));
            for _ in 0..self.between(2, 6) {
                let (name, other) = (self.pick(NAMES), self.pick(NAMES));
                let number = self.below(4096);
                code.extend(match self.below(5) {
                    0 => vec![format!("    let {name} = {argument}.{other}({number})?;")],
                    1 => vec![
                        format!("    if {argument}.{other} > {number} {{"),
                        format!("        return Err(Error::{result}(\"{name} is over the limit\"));"),
                        "    }".into(),
                    ],
                    2 => vec![
                        format!("    // {name} must be saved before {other} is acknowledged."),
                        format!("    self.{name}.push({kind}::new({number}));"),
                    ],
                    3 => vec![
                        format!("    for {name} in {argument}.{other}.iter().take(limit) {{"),
                        format!("        {value}.extend({name}.to_bytes());"),
                        "    }".into(),
                    ],
                    _ => vec![format!(
                        "    let {name} = {other}.as_ref().map_or({number}, |{value}| {value}.len());"
                    )],
                });
            }
            code.push(format!("    Ok({result}::default())"));
            code.push("}".into());
            code.push(String::new());
        }
        code.truncate(lines);
        code
    }

    /// A valid unified diff of one file.
    fn diff(&mut self, hunks: usize) -> String {
        let path = format!("crates/{}/src/{}.rs", self.pick(NAMES), self.pick(NAMES));
        let mut text = format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n");
        let (mut old_line, mut new_line) = (self.between(1, 60), 0);
        new_line += old_line;
        for _ in 0..hunks {
            let mut body = String::new();
            let (mut old_count, mut new_count) = (0, 0);
            let lines = self.between(6, 28);
            for (ix, line) in self.code(lines).into_iter().enumerate() {
                // Three lines of context around the changes, as `git diff` prints it.
                let sign = if ix < 3 || ix + 3 >= lines {
                    ' '
                } else {
                    *[' ', '-', '+', '+']
                        .get(self.below(4))
                        .expect("within the array")
                };
                old_count += usize::from(sign != '+');
                new_count += usize::from(sign != '-');
                body.push(sign);
                body.push_str(&line);
                body.push('\n');
            }
            text.push_str(&format!(
                "@@ -{old_line},{old_count} +{new_line},{new_count} @@\n{body}"
            ));
            let skipped = self.between(10, 80);
            old_line += old_count + skipped;
            new_line += new_count + skipped;
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::DiffFile;

    use super::*;

    #[test]
    fn rows_are_repeatable_valid_and_of_many_lengths() {
        let first = rows(2_000);
        let mut lengths = std::collections::BTreeSet::new();
        for (row, again) in first.iter().zip(rows(2_000)) {
            match (row, again) {
                (Row::Markdown(text), Row::Markdown(again)) => {
                    assert_eq!(*text, again);
                    lengths.insert(text.lines().count());
                }
                (Row::Diff(text), Row::Diff(again)) => {
                    assert_eq!(*text, again);
                    assert_eq!(DiffFile::parse(text).expect("a valid diff").len(), 1);
                    lengths.insert(text.lines().count());
                }
                _ => panic!("the rows changed between two calls"),
            }
        }
        assert!(lengths.len() > 60, "only {} lengths", lengths.len());
    }

    #[test]
    fn a_reply_loses_no_text_however_it_is_cut() {
        let joined = |step: usize| {
            let mut reply = Reply::new(50, 200);
            let mut pieces: Vec<Piece> = Vec::new();
            for piece in (0..4_000 / step).flat_map(|_| reply.take(step)) {
                match (pieces.last_mut(), piece) {
                    (Some(Piece::Text(text)), Piece::Text(more)) => text.push_str(&more),
                    (_, piece) => pieces.push(piece),
                }
            }
            pieces
        };
        assert!(joined(1).len() > 10);
        assert_eq!(joined(1), joined(8));
    }
}
