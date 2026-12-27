//! Text that isn't complete, shown as if its marks were.

use super::{
    build::{self, Built},
    lines::run,
};

/// Builds the blocks of a segment that will go on.
pub fn build(text: &str, is_tight: bool, number: Option<(u64, char)>) -> Built {
    let text = text[..clear_part(text)].trim_end();
    let built = build::build(text, text.len(), is_tight, number);
    let Some(start) = built.last_text.filter(|start| *start < text.len()) else {
        return built;
    };
    let (end, missing) = missing(&build::for_parser(text)[start..]);
    if missing.is_empty() {
        return built;
    }
    let real = start + end;
    let complete = format!("{}{missing}", &text[..real]);
    build::build(&complete, real, is_tight, number)
}

/// How much of it can be shown. The rest could still mean something else.
fn clear_part(text: &str) -> usize {
    if let Some(start) = head_of_table(text) {
        return start;
    }
    let start = text.rfind('\n').map_or(0, |end| end + 1);
    if is_unclear(&text[start..]) {
        return start;
    }
    let mut clear = text.trim_end_matches(['*', '_', '~', '`', '\\', '<']);
    if let Some(before) = clear.strip_suffix('[') {
        clear = before.strip_suffix('!').unwrap_or(before);
    }
    clear.len()
}

/// Whether a line could still start a list, a heading, code, a line below a heading and more.
fn is_unclear(line: &str) -> bool {
    let mut text = line.trim();
    let mut has_marker = false;
    // What follows such a mark can start something itself.
    while let Some(rest) = after_marker(text) {
        text = rest.trim_start();
        has_marker = true;
    }
    if text.is_empty() {
        return has_marker;
    }
    let after = text.trim_start_matches(|char: char| char.is_ascii_digit());
    let is_number = after.len() < text.len() && matches!(after, "" | "." | ")");
    let is_task = has_marker && matches!(text, "[" | "[x" | "[X" | "[ ]" | "[x]" | "[X]");
    let has_only_marks = text.bytes().all(|byte| b"#-=*_+|:`~ \t".contains(&byte));
    is_number || is_task || has_only_marks || text.starts_with("```") || text.starts_with("~~~")
}

/// What follows the mark of a quote or of a list item.
fn after_marker(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix('>') {
        return Some(rest);
    }
    let rest = match text.as_bytes().first()? {
        b'-' | b'*' | b'+' => &text[1..],
        b'0'..=b'9' => {
            let rest = text.trim_start_matches(|char: char| char.is_ascii_digit());
            rest.strip_prefix(['.', ')'])?
        }
        _ => return None,
    };
    rest.strip_prefix(' ')
}

/// Where a table starts, if the line below its head isn't complete yet.
fn head_of_table(text: &str) -> Option<usize> {
    let whole = text.strip_suffix('\n').unwrap_or(text);
    let mut start = whole.len();
    let mut count = 0;
    for line in whole.rsplit('\n') {
        if !line.trim_start().starts_with('|') {
            break;
        }
        start -= line.len() + usize::from(count > 0);
        count += 1;
    }
    let is_open = match count {
        0 => false,
        1 => true,
        2 => !text.ends_with('\n'),
        _ => false,
    };
    is_open.then_some(start)
}

/// A mark that isn't closed, such as `**`.
#[derive(Clone, Copy)]
struct Open {
    mark: u8,
    length: usize,
}

/// All marks that aren't closed, from the outside to the inside.
#[derive(Default)]
struct Marks {
    open: Vec<Open>,
    /// How many of them are `*`, `_` and `~`. Looking through all of them each time takes too long
    /// if there are thousands.
    counts: [usize; 3],
}

impl Marks {
    fn count(&mut self, mark: u8) -> &mut usize {
        let index = match mark {
            b'*' => 0,
            b'_' => 1,
            _ => 2,
        };
        &mut self.counts[index]
    }

    fn push(&mut self, open: Open) {
        *self.count(open.mark) += 1;
        self.open.push(open);
    }

    fn truncate(&mut self, length: usize) {
        while self.open.len() > length {
            let last = self.open.pop().expect("it isn't empty");
            *self.count(last.mark) -= 1;
        }
    }

    /// The last one of a kind. Everything after it was opened in there and not closed, so it
    /// doesn't count any more.
    fn last(&mut self, mark: u8) -> Option<&mut Open> {
        if *self.count(mark) == 0 {
            return None;
        }
        let at = self.open.iter().rposition(|open| open.mark == mark)?;
        self.truncate(at + 1);
        self.open.last_mut()
    }

    /// What closes all of them.
    fn closing(&self) -> String {
        let marks = self.open.iter().rev();
        marks
            .map(|open| char::from(open.mark).to_string().repeat(open.length))
            .collect()
    }
}

/// What has to be added to a text so that everything in it is closed, and after how much of it.
fn missing(text: &str) -> (usize, String) {
    let bytes = text.as_bytes();
    let last_angle = text.rfind('>').unwrap_or_default();
    let mut marks = Marks::default();
    // How many marks were open at each `[`.
    let mut brackets: Vec<usize> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 2,
            b'`' => {
                let length = run(&text[at..], b'`');
                at += length;
                match end_of_code(&text[at..], length) {
                    Some(end) => at += end,
                    None => return (text.len(), "`".repeat(length) + &marks.closing()),
                }
            }
            mark @ (b'*' | b'_' | b'~') => {
                let length = run(&text[at..], mark);
                let before = text[..at].chars().next_back();
                let after = text[at + length..].chars().next();
                take_marks(&mut marks, Open { mark, length }, before, after);
                at += length;
            }
            b'[' => {
                brackets.push(marks.open.len());
                at += 1;
            }
            b']' => {
                at += 1;
                let Some(outside) = brackets.pop().filter(|_| bytes.get(at) == Some(&b'(')) else {
                    continue;
                };
                at += 1;
                match end_of_address(&text[at..]) {
                    Some(end) => at += end,
                    None => {
                        marks.truncate(outside);
                        return (at, ")".to_owned() + &marks.closing());
                    }
                }
            }
            // Marks in an address or in HTML mean nothing.
            b'<' if at < last_angle => at += 1 + text[at + 1..].find('>').unwrap_or_default(),
            _ => at += 1,
        }
    }
    (text.len(), marks.closing())
}

/// Where the code after some backticks ends, if it does.
fn end_of_code(text: &str, length: usize) -> Option<usize> {
    let mut at = 0;
    loop {
        at += text[at..].find('`')?;
        let marks = run(&text[at..], b'`');
        at += marks;
        if marks == length {
            return Some(at);
        }
    }
}

fn end_of_address(text: &str) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    let mut chars = text.char_indices();
    while let Some((at, char)) = chars.next() {
        match char {
            '\\' => {
                chars.next();
            }
            _ if quote.is_some() => {
                if quote == Some(char) {
                    quote = None;
                }
            }
            '"' | '\'' if text[..at].ends_with(' ') => quote = Some(char),
            '(' => depth += 1,
            ')' if depth == 0 => return Some(at + 1),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Follows the rules of CommonMark for what opens and what closes.
fn take_marks(marks: &mut Marks, new: Open, before: Option<char>, after: Option<char>) {
    let is_space = |char: Option<char>| char.is_none_or(char::is_whitespace);
    let is_punctuation = |char: Option<char>| {
        char.is_some_and(|it| it.is_ascii_punctuation() || !it.is_ascii() && !it.is_alphanumeric())
    };
    let goes_right =
        !is_space(after) && (!is_punctuation(after) || is_space(before) || is_punctuation(before));
    let goes_left =
        !is_space(before) && (!is_punctuation(before) || is_space(after) || is_punctuation(after));
    let is_line = new.mark == b'_';
    let opens = goes_right && (!is_line || !goes_left || is_punctuation(before));
    let closes = goes_left && (!is_line || !goes_right || is_punctuation(after));

    let mut length = new.length;
    while closes && length > 0 {
        let Some(open) = marks.last(new.mark) else {
            break;
        };
        let both = open.length.min(length);
        length -= both;
        open.length -= both;
        if open.length == 0 {
            marks.truncate(marks.open.len() - 1);
        }
    }
    let is_mark = new.mark != b'~' || length <= 2;
    if opens && length > 0 && is_mark {
        let mark = new.mark;
        marks.push(Open { mark, length });
    }
}
