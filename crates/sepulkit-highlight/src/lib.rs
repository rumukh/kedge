//! Finds keywords, strings, comments and more in code, so that it can be shown in colours.
//!
//! It goes line by line. All it needs to know about the lines before is a small [`State`], so
//! text that grows at its end costs nothing extra, and after a key press in an editor only the
//! changed line has to be looked at again, see [`Lines`].
//!
//! It guesses from how things are written and doesn't understand the code. So it's sometimes
//! wrong, but it also works for code that isn't complete, and a line takes about a microsecond.
//! It doesn't matter what's in the text: it never fails, and the time only depends on the length.
//!
//! ```
//! use sepulkit_highlight::{Kind, Language, State};
//!
//! let rust = Language::named("rust").unwrap();
//! let mut spans = Vec::new();
//! let state = rust.line("let a = 1; /* one", State::default(), &mut spans);
//!
//! assert_eq!((spans[0].range.clone(), spans[0].kind), (0..3, Kind::Keyword));
//! spans.clear();
//! rust.line("still a comment */", state, &mut spans);
//! assert_eq!((spans[0].range.clone(), spans[0].kind), (0..18, Kind::Comment));
//! ```

use std::ops::Range;

mod code;
mod data;
mod language;
mod lines;
mod markdown;
mod markup;
mod scan;
mod shell;
mod style;
mod syntaxes;

pub use language::Language;
pub use lines::Lines;

/// What a piece of code is. Everything else has no span and looks like ordinary text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Comment,
    Keyword,
    String,
    /// Something special in a string, such as `\n`.
    Escape,
    Number,
    /// `true`, `null` and names in capital letters.
    Constant,
    Function,
    Type,
    /// The name of a value in something else, such as a key in JSON.
    Property,
    /// Something about what follows, such as `#[test]`, and options of commands.
    Attribute,
    Tag,
    /// Only where a language marks them, such as `$name`.
    Variable,
    Heading,
    Emphasis,
    Strong,
    Link,
    /// Code in Markdown.
    Code,
    Inserted,
    Deleted,
}

impl Kind {
    /// What themes for editors call it, which includes the ones of gpui-kit.
    pub fn name(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Keyword => "keyword",
            Self::String => "string",
            Self::Escape => "string.escape",
            Self::Number => "number",
            Self::Constant => "constant",
            Self::Function => "function",
            Self::Type => "type",
            Self::Property => "property",
            Self::Attribute => "attribute",
            Self::Tag => "tag",
            Self::Variable => "variable.special",
            Self::Heading => "title",
            Self::Emphasis => "emphasis",
            Self::Strong => "emphasis.strong",
            Self::Link => "link_uri",
            Self::Code => "text.literal",
            Self::Inserted => "created",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// In bytes, from the start of the line.
    pub range: Range<usize>,
    pub kind: Kind,
}

/// What the lines before mean for the next one, for example that it starts inside a comment.
/// The first line of a text starts with [`State::default`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct State {
    place: Place,
    /// Code in another language, such as the styles in a web page.
    guest: Option<(Language, Place)>,
}

impl State {
    /// Whether the next line is in a block of code in Markdown.
    pub fn is_in_block(&self) -> bool {
        matches!(self.place.inside, Inside::Fence { .. })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Place {
    inside: Inside,
    inserts: Inserts,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Inside {
    #[default]
    Nothing,
    /// Some comments can have others in them.
    Comment { depth: u8 },
    /// The kind of string with this number in its language.
    String { quote: u8 },
    /// A string or comment whose end has this many special characters, such as `"##`.
    Marked { marks: u8, kind: Marked },
    /// It ends with a certain word, which this number stands for.
    Until { word: u32, kind: Until },
    /// Between `<` and `>`.
    Tag,
    /// A value in a tag, in these quotes.
    TagValue { quote: u8 },
    /// Everything that's indented more than this belongs to a text.
    Indented { more_than: u8 },
    /// Code in Markdown. It ends with at least as many of these characters.
    Fence { mark: u8, length: u8 },
    /// A command whose line goes on in the next one.
    Arguments,
    /// A list of values in which this many brackets are open.
    List { open: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Marked {
    RustString,
    LuaString,
    LuaComment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Until {
    /// The word is alone in its line, and may be indented.
    Line,
    /// `)word"`, as in C++.
    Parenthesis,
}

/// Strings that have code in them, such as `${…}`. The text goes on inside the last one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Inserts {
    count: u8,
    all: [Insert; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Insert {
    /// The kind of string it's in. What's in a tag has none.
    quote: Option<u8>,
    /// How many brackets are open in it.
    open: u8,
}

impl Inserts {
    /// Returns false if there are too many.
    fn push(&mut self, quote: Option<u8>) -> bool {
        let Some(free) = self.all.get_mut(usize::from(self.count)) else {
            return false;
        };
        *free = Insert { quote, open: 0 };
        self.count += 1;
        true
    }

    fn last(&mut self) -> Option<&mut Insert> {
        self.all[..usize::from(self.count)].last_mut()
    }

    fn pop(&mut self) -> Option<Insert> {
        let last = *self.last()?;
        self.count -= 1;
        self.all[usize::from(self.count)] = Insert::default();
        Some(last)
    }
}

/// Where the spans of a line go.
type Spans = Vec<Span>;

/// Looks at a part of a line that's in another language. It starts at `offset`.
fn guest(language: Language, place: &mut Place, text: &str, offset: usize, spans: &mut Spans) {
    let mut found = Vec::new();
    let state = State {
        place: *place,
        guest: None,
    };
    *place = language.line(text, state, &mut found).place;
    append(spans, found, offset);
}

fn append(spans: &mut Spans, found: Spans, offset: usize) {
    for Span { range, kind } in found {
        add(spans, range.start + offset..range.end + offset, kind);
    }
}

/// Adds a span, or makes the last one longer if this only continues it.
fn add(spans: &mut Spans, range: Range<usize>, kind: Kind) {
    if range.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last) if last.kind == kind && last.range.end == range.start => {
            last.range.end = range.end;
        }
        _ => spans.push(Span { range, kind }),
    }
}
