//! Writes a formula in one line. Most pages also have its source, and then that's used. But without it,
//! only the place of each part says what it means, and `b²/2` would become `b22`.

use super::{Does, Gap, Open, Writer};

/// An element of a formula.
#[derive(Default)]
pub struct Math {
    /// So many parts have begun.
    parts: usize,
    /// Where the last parenthesis was opened.
    opened: Option<usize>,
}

/// What's in front of a part of an element, or without its number, at the end.
fn mark(name: &[u8], part: Option<usize>) -> &'static str {
    match (name, part) {
        (b"mfrac", Some(1)) => "(",
        (b"mfrac", Some(2)) => ")/(",
        (b"msup" | b"mover", Some(2)) => "^(",
        (b"msub" | b"munder" | b"msubsup" | b"munderover", Some(2)) => "_(",
        (b"msubsup" | b"munderover", Some(3)) => ")^(",
        (b"msqrt", Some(1)) => "√(",
        (b"mroot", Some(1)) => "root(",
        (b"mroot", Some(2)) | (b"mtr", Some(2..)) => ", ",
        (b"mtable", Some(2..)) => "; ",
        (_, None) => ")",
        _ => "",
    }
}

impl Writer<'_> {
    pub fn is_in_formula(&self) -> bool {
        let last = self.open.last().map(|open| &open.does);
        matches!(last, Some(Does::Formula | Does::Math(_)))
    }

    /// Another part of the innermost element begins.
    pub fn start_part(&mut self) {
        let is_math = |open: &mut Open| matches!(open.does, Does::Math(_));
        let Some(mut open) = self.open.pop_if(is_math) else {
            return;
        };
        if let Does::Math(math) = &mut open.does {
            math.parts += 1;
            self.write_mark(math, mark(&open.name, Some(math.parts)));
        }
        self.open.push(open);
    }

    pub fn end_math(&mut self, open: &mut Open) {
        if let Does::Math(math) = &mut open.does
            && math.opened.is_some()
        {
            self.write_mark(math, mark(&open.name, None));
        }
    }

    fn write_mark(&mut self, math: &mut Math, mark: &str) {
        let mut rest = mark;
        if let Some(after) = mark.strip_prefix(')')
            && let Some(at) = math.opened.take()
        {
            rest = after;
            let group = self.text.get(at..);
            let inside = group.and_then(|group| group.strip_prefix('('));
            let is_number = |inside: &str| inside.bytes().all(|byte| byte.is_ascii_digit());
            match inside {
                Some(inside) if is_number(inside) || inside.chars().nth(1).is_none() => {
                    self.text.remove(at);
                    self.gap = Gap::Space;
                }
                Some(_) => self.push(")"),
                // The source of the formula has taken its place.
                None => {}
            }
        }
        if rest.is_empty() {
            return;
        }
        self.keep_apart(rest);
        // `2 3/4` isn't `23/4`.
        let starts_group = matches!(rest, "(" | "root(");
        if starts_group
            && self
                .text
                .ends_with(|c: char| c.is_alphanumeric() || c == ')')
        {
            self.gap = self.gap.max(Gap::Space);
        }
        self.word(rest);
        if rest.ends_with('(') {
            // There may have been no room for it.
            math.opened = self.text.len().checked_sub(1);
        }
    }

    /// After something without its parentheses, a name or a number has to be apart, as in `x^2 y`. Nothing
    /// else has.
    pub fn keep_apart(&mut self, next: &str) {
        let mut open = self.open.iter().rev();
        let formula = open.find(|open| matches!(open.does, Does::Formula));
        // What's in front of the whole formula is up to the page.
        let has_begun = formula.is_some_and(|formula| formula.at.is_some());
        if has_begun && !next.starts_with(|c: char| c.is_alphanumeric() || c.is_whitespace()) {
            self.gap = Gap::None;
        }
    }
}
