//! The colours of a text that changes, such as the one in an editor.

use std::ops::Range;

use crate::{Language, Span, State};

#[derive(Clone, Debug)]
pub struct Lines {
    language: Language,
    lines: Vec<Line>,
}

#[derive(Clone, Debug, Default)]
struct Line {
    spans: Vec<Span>,
    /// What this line means for the next one.
    after: State,
}

impl Lines {
    pub fn new<'a>(language: Language, text: impl IntoIterator<Item = &'a str>) -> Self {
        let mut state = State::default();
        let lines = text.into_iter().map(|text| {
            let mut spans = Vec::new();
            state = language.line(text, state, &mut spans);
            Line {
                spans,
                after: state,
            }
        });
        Self {
            language,
            lines: lines.collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Nothing for a line that doesn't exist.
    pub fn spans(&self, line: usize) -> &[Span] {
        self.lines.get(line).map_or(&[], |line| &line.spans)
    }

    /// Call this when the lines in `old` were replaced by `new` others. `text` returns a line of
    /// the changed text. Returns the lines whose colours may be different now.
    ///
    /// Usually it only looks at the changed lines. If one of them starts a comment, for example,
    /// it goes on until nothing is different any more.
    pub fn change<S: AsRef<str>>(
        &mut self,
        old: Range<usize>,
        new: usize,
        mut text: impl FnMut(usize) -> S,
    ) -> Range<usize> {
        let end = old.end.min(self.lines.len());
        let start = old.start.min(end);
        let state = |lines: &[Line], line: usize| match line {
            0 => State::default(),
            _ => lines[line - 1].after,
        };
        // What the first unchanged line has started with.
        let mut before = state(&self.lines, end);
        let mut current = state(&self.lines, start);
        self.lines
            .splice(start..end, std::iter::repeat_with(Line::default).take(new));
        let mut at = start;
        while at < self.lines.len() && (at < start + new || current != before) {
            let line = &mut self.lines[at];
            if at >= start + new {
                before = line.after;
            }
            line.spans.clear();
            current = self
                .language
                .line(text(at).as_ref(), current, &mut line.spans);
            line.after = current;
            at += 1;
        }
        start..at
    }
}
