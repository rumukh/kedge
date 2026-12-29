//! The colours of code blocks.
//!
//! What a line looks like depends on the lines above it, but only through a small state. So after a
//! change, only lines are looked at again that are visible and whose text or state is different.

use std::ops::Range;

use sepulkit_highlight::{Language, Span, State};

use crate::{
    document::{Damage, Document, DocumentId},
    markdown::Kind,
};

/// In very long blocks, it starts so many lines above the visible ones. Something that goes over
/// more lines than that, like a long comment, may then have the wrong colour.
const FAR: usize = 2_000;

#[derive(Debug, Default)]
pub struct Colours {
    document: Option<DocumentId>,
    lines: Vec<Option<Line>>,
}

#[derive(Debug)]
struct Line {
    /// What it was made with.
    before: Place,
    after: State,
    spans: Vec<Span>,
}

/// What a line of code depends on beside its own text.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    language: Language,
    state: State,
}

impl Colours {
    /// Takes over what has changed in the document, which can also be another one now.
    pub fn update(&mut self, document: &Document, damage: &[Damage]) {
        if self.document != Some(document.id()) {
            self.document = Some(document.id());
            self.lines.clear();
        } else {
            for Damage { lines, restyled } in damage {
                let new = (0..lines.new).map(|_| None);
                self.lines.splice(lines.first..lines.first + lines.old, new);
                self.lines[restyled.clone()].fill_with(|| None);
            }
        }
        self.lines
            .resize_with(document.text().line_count(), || None);
    }

    /// Call this before asking for the spans of these lines.
    pub fn prepare(&mut self, document: &Document, visible: Range<usize>) {
        let kind = |line: usize| document.style(line).kind;
        let mut fence = visible.start;
        while fence > 0 && kind(fence) == Kind::Code {
            fence -= 1;
        }
        let mut place = language(document, fence);
        let start = (fence + 1).max(visible.start.saturating_sub(FAR));
        let start = start.min(visible.start.max(fence + 1));
        for (index, line) in (start..visible.end).zip(&mut self.lines[start..]) {
            if kind(index) != Kind::Code {
                place = language(document, index);
                continue;
            }
            let Some(before) = place else {
                *line = None;
                continue;
            };
            let known = line.take().filter(|line| line.before == before);
            let new = known.unwrap_or_else(|| Line::new(document, index, before));
            place = Some(Place {
                state: new.after,
                ..before
            });
            *line = Some(new);
        }
    }

    /// Sorted, and in bytes of the line. Empty for everything but code.
    pub fn spans(&self, line: usize) -> &[Span] {
        let line = self.lines.get(line).and_then(Option::as_ref);
        line.map_or(&[], |line| &line.spans)
    }
}

impl Line {
    fn new(document: &Document, index: usize, before: Place) -> Self {
        let text = document.text().line(index);
        let style = document.style(index);
        // The signs of a quote around it aren't code.
        let prefix = if style.quotes > 0 { style.prefix } else { 0 };
        let mut spans = Vec::new();
        let after = before
            .language
            .line(&text[prefix..], before.state, &mut spans);
        for span in &mut spans {
            span.range = span.range.start + prefix..span.range.end + prefix;
        }
        Self {
            before,
            after,
            spans,
        }
    }
}

/// What the line that starts a code block says about it. `None` if it says nothing, or if it's
/// another line.
fn language(document: &Document, fence: usize) -> Option<Place> {
    let style = document.style(fence);
    if !matches!(style.kind, Kind::Fence | Kind::OpenFence) {
        return None;
    }
    let line = document.text().line(fence);
    let name = line[style.prefix..].trim_start_matches(['`', '~']);
    Some(Place {
        language: Language::named(name)?,
        state: State::default(),
    })
}

#[cfg(test)]
mod tests {
    use sepulkit_highlight::Kind as Token;

    use super::*;
    use crate::{
        content::Selection,
        fragment::Fragment,
        testing::{Random, rounds},
    };

    fn document(text: &str) -> Document {
        Document::new(&Fragment::from_text(text), Selection::default())
    }

    fn follow(colours: &mut Colours, document: &mut Document) {
        let damage = document.take_damage();
        colours.update(document, &damage);
    }

    /// The coloured parts of all lines.
    fn coloured(colours: &mut Colours, document: &Document) -> Vec<(usize, String, Token)> {
        let lines = document.text().line_count();
        colours.prepare(document, 0..lines);
        let parts = (0..lines).flat_map(|line| {
            let text = document.text().line(line);
            let spans = colours.spans(line).iter();
            spans.map(move |span| (line, text[span.range.clone()].to_owned(), span.kind))
        });
        parts.collect()
    }

    #[test]
    fn only_code_with_a_known_language_has_colours() {
        let text = "let a\n```rust\nlet a\n```\nlet b\n```\nlet c\n```\n~~~~ python\ndef d\n~~~~\n> ```rs\n> let e\n- ```rs\n  let f";
        let mut document = document(text);
        let mut colours = Colours::default();
        follow(&mut colours, &mut document);
        let expected = [
            (2, "let", Token::Keyword),
            (9, "def", Token::Keyword),
            (9, "d", Token::Function),
            (12, "let", Token::Keyword),
            (14, "let", Token::Keyword),
        ];
        let expected = expected.map(|(line, text, kind)| (line, text.to_owned(), kind));
        assert_eq!(coloured(&mut colours, &document), expected);
    }

    #[test]
    fn a_change_reaches_the_lines_below() {
        let mut document = document("```rust\nlet a;\nlet b;\n```");
        let mut colours = Colours::default();
        follow(&mut colours, &mut document);
        assert_eq!(coloured(&mut colours, &document).len(), 2);

        document.move_to(8);
        document.type_text("/*");
        follow(&mut colours, &mut document);
        let kinds = coloured(&mut colours, &document);
        assert!(kinds.iter().all(|(.., kind)| *kind == Token::Comment));

        document.move_to(3);
        document.type_text("x");
        follow(&mut colours, &mut document);
        assert_eq!(coloured(&mut colours, &document), []);
    }

    #[test]
    fn what_is_out_of_view_isnt_looked_at() {
        let text = format!("```rust\n{}```", "let a;\n".repeat(10_000));
        let mut document = document(&text);
        let mut colours = Colours::default();
        follow(&mut colours, &mut document);
        colours.prepare(&document, 9_000..9_010);
        let known = colours.lines.iter().filter(|line| line.is_some()).count();
        assert_eq!(known, FAR + 10);
        assert_eq!(colours.spans(9_005).len(), 1);
        assert_eq!(colours.spans(9_010).len(), 0);
    }

    #[test]
    fn changes_give_the_same_colours_as_a_new_document() {
        let mut random = Random::new(51);
        let pieces = [
            "```rust\n",
            "```\n",
            "/*",
            "*/",
            "\"",
            "let a = 1;",
            "\n",
            "// b",
            "fn c()",
        ];
        for _ in 0..rounds(300) {
            let mut document = document("");
            let mut colours = Colours::default();
            for _ in 0..30 {
                let range = random.range_in(document.text().as_str());
                document.select(range.start, range.end);
                document.type_text(random.one_of(&pieces));
                follow(&mut colours, &mut document);
                if random.below(3) == 0 {
                    let line = random.below(document.text().line_count());
                    colours.prepare(&document, line..line + 1);
                }
                if random.below(5) == 0 {
                    let mut new = Colours::default();
                    new.update(&document, &[]);
                    let expected = coloured(&mut new, &document);
                    assert_eq!(coloured(&mut colours, &document), expected);
                }
            }
        }
    }
}
