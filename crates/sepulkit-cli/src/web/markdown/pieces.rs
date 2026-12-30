//! Takes a page apart into tags and text, in the order in which they're there.

use std::mem::take;

use html5gum::{
    Span, StringReader, Tokenizer,
    emitters::callback::{Callback, CallbackEmitter, CallbackEvent},
    naive_next_state,
};

use super::elements::{breaks_out, is_foreign};

/// The attributes that mean something here. A page can have millions of others.
const KNOWN: [&str; 25] = [
    "alt",
    "alttext",
    "aria-hidden",
    "checked",
    "class",
    "colspan",
    "content",
    "data-lang",
    "data-language",
    "data-line",
    "data-src",
    "disabled",
    "encoding",
    "hidden",
    "href",
    "http-equiv",
    "id",
    "open",
    "role",
    "rowspan",
    "src",
    "start",
    "style",
    "type",
    "value",
];

pub enum Piece {
    Start(Tag),
    /// The end of an element with this name.
    End(Vec<u8>),
    Text(String),
}

#[derive(Default)]
pub struct Tag {
    pub name: Vec<u8>,
    values: Vec<(&'static str, String)>,
    /// It's also the end of the element.
    pub is_closed: bool,
}

impl Tag {
    /// The value of one of the [`KNOWN`] attributes.
    pub fn value(&self, name: &str) -> Option<&str> {
        debug_assert!(KNOWN.contains(&name), "{name}");
        let mut values = self.values.iter();
        values.find(|(it, _)| *it == name).map(|(_, it)| &**it)
    }
}

/// Puts a tag together.
#[derive(Default)]
struct Collector {
    tag: Tag,
    /// The next value belongs to the last attribute of the tag.
    is_known: bool,
}

impl Callback<Piece, ()> for Collector {
    fn handle_event(&mut self, event: CallbackEvent<'_>, _: Span<()>) -> Option<Piece> {
        match event {
            CallbackEvent::OpenStartTag { name } => {
                self.is_known = false;
                self.tag = Tag {
                    name: name.to_owned(),
                    ..Tag::default()
                };
            }
            CallbackEvent::AttributeName { name } => {
                let known = KNOWN.iter().find(|it| it.as_bytes() == name);
                // If it's there twice, the first one counts.
                let new = known.filter(|name| self.tag.value(name).is_none());
                self.is_known = new.is_some();
                let new = new.map(|name| (*name, String::new()));
                self.tag.values.extend(new);
            }
            CallbackEvent::AttributeValue { value } => {
                if let Some((_, last)) = self.tag.values.last_mut().filter(|_| self.is_known) {
                    *last = String::from_utf8_lossy(value).into_owned();
                }
            }
            CallbackEvent::CloseStartTag { self_closing } => {
                let mut tag = take(&mut self.tag);
                tag.is_closed = self_closing;
                return Some(Piece::Start(tag));
            }
            CallbackEvent::EndTag { name } => return Some(Piece::End(name.to_owned())),
            CallbackEvent::String { value } => {
                let text = String::from_utf8_lossy(value).into_owned();
                return Some(Piece::Text(text));
            }
            // Every mistake in the page would also be one, and there can be millions of them.
            _ => {}
        }
        None
    }
}

pub struct Pieces<'a> {
    tokens: Tokenizer<StringReader<'a>, CallbackEmitter<Collector, Piece>>,
    is_xml: bool,
    /// So many images and formulas are open. They have rules of their own.
    foreign: usize,
}

impl<'a> Pieces<'a> {
    pub fn new(page: &'a str, is_xml: bool) -> Self {
        let collector = CallbackEmitter::new(Collector::default());
        Self {
            tokens: Tokenizer::new_with_emitter(page, collector),
            is_xml,
            foreign: 0,
        }
    }
}

impl Iterator for Pieces<'_> {
    type Item = Piece;

    fn next(&mut self) -> Option<Piece> {
        let Ok(mut piece) = self.tokens.next()?;
        match &mut piece {
            Piece::Start(tag) => {
                if breaks_out(&tag.name) {
                    self.foreign = 0;
                }
                let is_foreign = is_foreign(&tag.name);
                // Everywhere else, a `/` at the end of a tag means nothing.
                tag.is_closed &= self.is_xml || is_foreign || self.foreign > 0;
                if tag.is_closed {
                    return Some(piece);
                }
                self.foreign += usize::from(is_foreign);
                // What's in a script isn't made of tags, for example.
                if self.foreign == 0
                    && let Some(state) = naive_next_state(&tag.name)
                {
                    self.tokens.set_state(state);
                }
            }
            Piece::End(name) if is_foreign(name) => self.foreign = self.foreign.saturating_sub(1),
            _ => {}
        }
        Some(piece)
    }
}
