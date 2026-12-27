//! Contents that aren't in the state of a chat, because they're large. The host is asked for them
//! when somebody wants to see them.

use std::collections::HashMap;

use ahp_types::{
    commands::{ContentEncoding, ResourceReadParams, ResourceReadResult},
    common::Uri,
};
use base64::{Engine, prelude::BASE64_STANDARD};

use crate::words;

/// Of anything larger than this, only the start and the end are loaded.
const LARGE: u64 = 1_000_000;

/// How much is loaded of each of them.
const PART: u64 = 200_000;

/// A part of a content, or all of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Read {
    pub uri: Uri,
    /// Without these, it's all of it.
    pub position: Option<u64>,
    pub length: Option<u64>,
}

impl Read {
    /// The parameters of AHP's `resourceRead`. `channel` is the one of the chat.
    pub fn params(&self, channel: Uri) -> ResourceReadParams {
        let number = |number: Option<u64>| number.and_then(|number| i64::try_from(number).ok());
        ResourceReadParams {
            channel,
            meta: None,
            uri: self.uri.clone(),
            encoding: Some(ContentEncoding::Utf8),
            position: number(self.position),
            length: number(self.length),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Coming,
    /// The second part is the end of something that's too large, after so many bytes that nobody
    /// has loaded.
    Text(String, Option<(u64, String)>),
    /// Not text.
    Other(String),
    Failed(String),
}

#[derive(Debug, Default)]
pub struct Contents {
    known: HashMap<Uri, Content>,
    wanted: Vec<Read>,
}

impl Contents {
    /// If it isn't there, it's wanted from now on.
    pub fn get(&mut self, uri: &str, size: Option<i64>) -> &Content {
        // It's looked up twice, because the borrow checker can't follow an early return.
        if !self.known.contains_key(uri) {
            self.want(uri, size);
        }
        &self.known[uri]
    }

    fn want(&mut self, uri: &str, size: Option<i64>) {
        let size = size.and_then(|size| u64::try_from(size).ok());
        let is_large = size.is_some_and(|size| size > LARGE);
        self.known.insert(uri.to_owned(), Content::Coming);
        self.wanted.push(Read {
            uri: uri.to_owned(),
            position: is_large.then_some(0),
            length: is_large.then_some(PART),
        });
    }

    /// What has to be loaded now.
    pub fn take_wanted(&mut self) -> Vec<Read> {
        std::mem::take(&mut self.wanted)
    }

    /// Tries again to load what has failed.
    pub fn retry(&mut self, uri: &str) {
        if let Some(Content::Failed(_)) = self.known.get(uri) {
            self.known.remove(uri);
        }
    }

    /// Takes what the host has sent, or why it hasn't.
    pub fn loaded(&mut self, read: &Read, result: Result<ResourceReadResult, String>) {
        let result = match result {
            Ok(result) => result,
            Err(problem) => {
                self.known
                    .insert(read.uri.clone(), Content::Failed(problem));
                return;
            }
        };
        let text = match text(&result) {
            Ok(text) => text,
            Err(what) => {
                self.known.insert(read.uri.clone(), Content::Other(what));
                return;
            }
        };
        let start = read.position.unwrap_or_default();
        let end = start + text.len() as u64;
        // Without a size, it's everything, whatever was asked for.
        let size = result.size.and_then(|size| u64::try_from(size).ok());
        let content = match (size, self.known.remove(&read.uri)) {
            (Some(size), Some(Content::Text(first, _))) if start > 0 => {
                let missing = start.saturating_sub(first.len() as u64);
                debug_assert!(end <= size);
                Content::Text(first, Some((missing, text)))
            }
            (Some(size), _) if end < size => {
                let position = size.saturating_sub(PART).max(end);
                self.wanted.push(Read {
                    uri: read.uri.clone(),
                    position: Some(position),
                    length: Some(PART),
                });
                Content::Text(text, Some((size - end, String::new())))
            }
            _ => Content::Text(text, None),
        };
        self.known.insert(read.uri.clone(), content);
    }
}

/// The text in it, or what it is instead.
fn text(result: &ResourceReadResult) -> Result<String, String> {
    if result.encoding == ContentEncoding::Utf8 {
        return Ok(result.data.clone());
    }
    let bytes = BASE64_STANDARD.decode(&result.data);
    let bytes = bytes.map_err(|_| "Something that can't be read".to_owned())?;
    let size = result.size.and_then(|size| u64::try_from(size).ok());
    let size = words::size(size.unwrap_or(bytes.len() as u64));
    String::from_utf8(bytes).map_err(|_| {
        let kind = result.content_type.as_deref().unwrap_or("Not text");
        format!("{kind}, {size}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(data: &str, size: Option<i64>) -> Result<ResourceReadResult, String> {
        Ok(ResourceReadResult {
            data: data.into(),
            encoding: ContentEncoding::Utf8,
            content_type: None,
            size,
        })
    }

    #[test]
    fn something_is_only_asked_for_once() {
        let mut contents = Contents::default();
        assert_eq!(contents.get("a", Some(10)), &Content::Coming);
        assert_eq!(contents.get("a", Some(10)), &Content::Coming);
        let wanted = contents.take_wanted();
        assert_eq!(wanted.len(), 1);
        assert_eq!((wanted[0].position, wanted[0].length), (None, None));

        contents.loaded(&wanted[0], Err("lost".into()));
        assert_eq!(contents.get("a", None), &Content::Failed("lost".into()));
        assert_eq!(contents.take_wanted(), []);
        contents.retry("a");
        assert_eq!(contents.get("a", None), &Content::Coming);
        contents.loaded(&wanted[0], result("text", None));
        assert_eq!(contents.get("a", None), &Content::Text("text".into(), None));
    }

    #[test]
    fn only_both_ends_of_something_huge_are_loaded() {
        let mut contents = Contents::default();
        contents.get("a", Some(5_000_000));
        let first = contents.take_wanted().remove(0);
        assert_eq!((first.position, first.length), (Some(0), Some(PART)));

        let start = "a".repeat(PART as usize);
        contents.loaded(&first, result(&start, Some(5_000_000)));
        let last = contents.take_wanted().remove(0);
        assert_eq!(last.position, Some(5_000_000 - PART));
        contents.loaded(&last, result("the end", Some(5_000_000)));
        let expected = Content::Text(start, Some((4_600_000, "the end".into())));
        assert_eq!(contents.get("a", None), &expected);
        assert_eq!(contents.take_wanted(), []);

        // Some hosts always send everything.
        contents.get("b", Some(5_000_000));
        contents.loaded(
            &Read {
                uri: "b".into(),
                ..first
            },
            result("all", None),
        );
        assert_eq!(contents.get("b", None), &Content::Text("all".into(), None));
    }

    #[test]
    fn what_isnt_text_says_what_it_is() {
        let mut contents = Contents::default();
        contents.get("a", None);
        let read = contents.take_wanted().remove(0);
        let image = ResourceReadResult {
            data: BASE64_STANDARD.encode([0xFF; 3000]),
            encoding: ContentEncoding::Base64,
            content_type: Some("image/png".into()),
            size: None,
        };
        contents.loaded(&read, Ok(image));
        let expected = Content::Other("image/png, 3 KB".into());
        assert_eq!(contents.get("a", None), &expected);
    }
}
