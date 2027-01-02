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
    /// It's another one if the content is.
    nonce: Option<String>,
    /// Without these, it's all of it.
    pub position: Option<u64>,
    pub length: Option<u64>,
}

/// What tells contents apart.
fn name(uri: &str, nonce: Option<&str>) -> String {
    match nonce {
        Some(nonce) => format!("{uri} {nonce}"),
        None => uri.to_owned(),
    }
}

impl Read {
    /// Everything, however large it is.
    pub fn whole(uri: &str, nonce: Option<&str>) -> Self {
        Self {
            uri: uri.to_owned(),
            nonce: nonce.map(str::to_owned),
            position: None,
            length: None,
        }
    }

    /// The name of the content.
    pub fn name(&self) -> String {
        name(&self.uri, self.nonce.as_deref())
    }

    /// The parameters of AHP's `resourceRead`. `channel` is the one of the chat.
    pub fn params(&self, channel: Uri) -> ResourceReadParams {
        self.params_for(channel, ContentEncoding::Utf8)
    }

    /// The same for something that isn't text.
    pub fn params_of_bytes(&self, channel: Uri) -> ResourceReadParams {
        self.params_for(channel, ContentEncoding::Base64)
    }

    pub(crate) fn params_for(&self, channel: Uri, encoding: ContentEncoding) -> ResourceReadParams {
        let number = |number: Option<u64>| number.and_then(|number| i64::try_from(number).ok());
        ResourceReadParams {
            channel,
            meta: None,
            uri: self.uri.clone(),
            encoding: Some(encoding),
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
    /// By their names.
    known: HashMap<String, Content>,
    wanted: Vec<Read>,
    /// What somebody has asked for since the last [`Self::take_used`].
    used: Vec<String>,
    /// While this is set, what couldn't be loaded is wanted again.
    pub tries_again: bool,
}

impl Contents {
    /// If it isn't there, it's wanted from now on.
    pub fn get(&mut self, uri: &str, nonce: Option<&str>, size: Option<i64>) -> &Content {
        let name = name(uri, nonce);
        self.used.push(name.clone());
        let is_there = match self.known.get(&name) {
            Some(Content::Failed(_)) => !self.tries_again,
            known => known.is_some(),
        };
        if !is_there {
            self.known.insert(name.clone(), Content::Coming);
            self.want(uri, nonce, size);
        }
        &self.known[&name]
    }

    /// Something that has no nonce, if it's there. Otherwise, nobody asks for it.
    pub fn known(&self, uri: &str) -> Option<&Content> {
        let content = self.known.get(uri);
        content.filter(|content| matches!(content, Content::Text(..)))
    }

    /// Whether it's still on its way, at least some of it.
    pub fn is_coming(&self, name: &str) -> bool {
        match self.known.get(name) {
            Some(Content::Coming) => true,
            // Its end comes after its start.
            Some(Content::Text(_, Some((_, end)))) => end.is_empty(),
            _ => false,
        }
    }

    /// Nobody needs it any more.
    pub fn forget(&mut self, name: &str) {
        self.known.remove(name);
    }

    /// The names of the contents that were asked for since the last time.
    pub fn take_used(&mut self) -> Vec<String> {
        std::mem::take(&mut self.used)
    }

    fn want(&mut self, uri: &str, nonce: Option<&str>, size: Option<i64>) {
        let size = size.and_then(|size| u64::try_from(size).ok());
        let is_large = size.is_some_and(|size| size > LARGE);
        self.wanted.push(Read {
            uri: uri.to_owned(),
            nonce: nonce.map(str::to_owned),
            position: is_large.then_some(0),
            length: is_large.then_some(PART),
        });
    }

    /// What has to be loaded now.
    pub fn take_wanted(&mut self) -> Vec<Read> {
        std::mem::take(&mut self.wanted)
    }

    /// Takes what the host has sent, or why it hasn't.
    pub fn loaded(&mut self, read: &Read, result: Result<ResourceReadResult, String>) {
        let name = read.name();
        let result = match result {
            Ok(result) => result,
            Err(problem) => {
                self.known.insert(name, Content::Failed(problem));
                return;
            }
        };
        let (text, length) = match text(&result, read.length.is_some()) {
            Ok(text) => text,
            Err(what) => {
                self.known.insert(name, Content::Other(what));
                return;
            }
        };
        let start = read.position.unwrap_or_default();
        let end = start.saturating_add(length);
        // Without a size, it's everything, whatever was asked for.
        let size = result.size.and_then(|size| u64::try_from(size).ok());
        let content = match (size, self.known.remove(&name)) {
            (Some(_), Some(Content::Text(first, _))) if start > 0 => {
                let missing = start.saturating_sub(first.len() as u64);
                Content::Text(first, Some((missing, text)))
            }
            // Asking for more would only bring the same answer again.
            (Some(size), _) if end < size && length == 0 => {
                Content::Failed("The host has sent nothing.".into())
            }
            (Some(size), _) if end < size => {
                let position = size.saturating_sub(PART).max(end);
                self.wanted.push(Read {
                    position: Some(position),
                    length: Some(PART),
                    ..read.clone()
                });
                Content::Text(text, Some((size - end, String::new())))
            }
            _ => Content::Text(text, None),
        };
        self.known.insert(name, content);
    }
}

/// All of a text that was loaded at once, or what it is instead.
pub fn whole_text(result: &ResourceReadResult) -> Result<String, String> {
    text(result, false).map(|(text, _)| text)
}

/// The text in it and how many bytes that is, or what it is instead.
fn text(result: &ResourceReadResult, is_part: bool) -> Result<(String, u64), String> {
    if result.encoding == ContentEncoding::Utf8 {
        return Ok((result.data.clone(), result.data.len() as u64));
    }
    let bytes = BASE64_STANDARD.decode(&result.data);
    let bytes = bytes.map_err(|_| "Something that can't be read".to_owned())?;
    let length = bytes.len() as u64;
    // A part can start and end within a letter. Then the host can't send it as text.
    let whole = if is_part {
        whole_letters(&bytes)
    } else {
        &bytes
    };
    if let Ok(text) = std::str::from_utf8(whole) {
        return Ok((text.to_owned(), length));
    }
    let size = result.size.and_then(|size| u64::try_from(size).ok());
    let size = words::size(size.unwrap_or(length));
    let kind = result.content_type.as_deref().unwrap_or("Not text");
    Err(format!("{kind}, {size}"))
}

/// Leaves out the rest of a letter at the start and the start of one at the end.
fn whole_letters(bytes: &[u8]) -> &[u8] {
    let is_inside = |byte: &&u8| **byte & 0b1100_0000 == 0b1000_0000;
    // No letter has more than four bytes.
    let start = bytes.iter().take(3).take_while(is_inside).count();
    let bytes = &bytes[start..];
    match std::str::from_utf8(bytes) {
        Err(error) if error.error_len().is_none() => &bytes[..error.valid_up_to()],
        _ => bytes,
    }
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
        assert_eq!(contents.get("a", None, Some(10)), &Content::Coming);
        assert_eq!(contents.get("a", None, Some(10)), &Content::Coming);
        let wanted = contents.take_wanted();
        assert_eq!(wanted.len(), 1);
        assert_eq!((wanted[0].position, wanted[0].length), (None, None));

        contents.loaded(&wanted[0], Err("lost".into()));
        assert_eq!(
            contents.get("a", None, None),
            &Content::Failed("lost".into())
        );
        assert_eq!(contents.take_wanted(), []);
        contents.tries_again = true;
        assert_eq!(contents.get("a", None, None), &Content::Coming);
        assert_eq!(contents.get("a", None, None), &Content::Coming);
        assert_eq!(contents.take_wanted().len(), 1);
        contents.loaded(&wanted[0], result("text", None));
        assert_eq!(
            contents.get("a", None, None),
            &Content::Text("text".into(), None)
        );
    }

    #[test]
    fn another_version_is_another_content() {
        let mut contents = Contents::default();
        contents.get("a", Some("1"), None);
        let read = contents.take_wanted().remove(0);
        contents.loaded(&read, result("one", None));
        let one = Content::Text("one".into(), None);
        assert_eq!(contents.get("a", Some("1"), None), &one);
        assert_eq!(contents.get("a", Some("2"), None), &Content::Coming);
        let names: Vec<String> = contents.take_wanted().iter().map(Read::name).collect();
        assert_eq!(names, ["a 2"]);
    }

    /// The same question would only bring the same answer.
    #[test]
    fn nobody_asks_forever() {
        let mut contents = Contents::default();
        contents.get("a", None, Some(1_000));
        let read = contents.take_wanted().remove(0);
        contents.loaded(&read, result("", Some(1_000)));
        assert_eq!(contents.take_wanted(), []);
        let content = contents.get("a", None, None);
        assert!(matches!(content, Content::Failed(_)), "{content:?}");
    }

    #[test]
    fn only_both_ends_of_something_huge_are_loaded() {
        let mut contents = Contents::default();
        contents.get("a", None, Some(5_000_000));
        let first = contents.take_wanted().remove(0);
        assert_eq!((first.position, first.length), (Some(0), Some(PART)));

        let start = "a".repeat(PART as usize);
        contents.loaded(&first, result(&start, Some(5_000_000)));
        let last = contents.take_wanted().remove(0);
        assert_eq!(last.position, Some(5_000_000 - PART));
        contents.loaded(&last, result("the end", Some(5_000_000)));
        let expected = Content::Text(start, Some((4_600_000, "the end".into())));
        assert_eq!(contents.get("a", None, None), &expected);
        assert_eq!(contents.take_wanted(), []);

        // Some hosts always send everything.
        contents.get("b", None, Some(5_000_000));
        contents.loaded(
            &Read {
                uri: "b".into(),
                ..first
            },
            result("all", None),
        );
        assert_eq!(
            contents.get("b", None, None),
            &Content::Text("all".into(), None)
        );
    }

    /// The host only counts bytes. If a part starts or ends within a letter, it isn't text for it.
    #[test]
    fn a_part_can_start_and_end_within_a_letter() {
        let whole = "яж€𝄞".repeat(500_000);
        let size = whole.len() as u64;
        let part = |start: u64, end: u64| {
            let bytes = &whole.as_bytes()[start as usize..end as usize];
            Ok(ResourceReadResult {
                data: BASE64_STANDARD.encode(bytes),
                encoding: ContentEncoding::Base64,
                content_type: Some("text/plain".into()),
                size: Some(size as i64),
            })
        };
        for cut in 0..4 {
            let mut contents = Contents::default();
            contents.get("a", None, Some(size as i64));
            let first = contents.take_wanted().remove(0);
            contents.loaded(&first, part(0, PART + cut));
            let last = contents.take_wanted().remove(0);
            let start = last.position.unwrap() + cut;
            contents.loaded(&last, part(start, size));
            let Content::Text(first, Some((missing, last))) = contents.get("a", None, None) else {
                panic!("{cut}");
            };
            assert!(whole.starts_with(first.as_str()) && whole.ends_with(last.as_str()));
            assert!(first.len() as u64 > PART + cut - 4);
            assert!(last.len() as u64 > size - start - 4);
            let all = first.len() as u64 + missing + last.len() as u64;
            assert!(size - all < 8, "{cut}: {}", size - all);
        }
    }

    #[test]
    fn what_isnt_text_says_what_it_is() {
        let mut contents = Contents::default();
        contents.get("a", None, None);
        let read = contents.take_wanted().remove(0);
        let image = ResourceReadResult {
            data: BASE64_STANDARD.encode([0xFF; 3000]),
            encoding: ContentEncoding::Base64,
            content_type: Some("image/png".into()),
            size: None,
        };
        contents.loaded(&read, Ok(image));
        let expected = Content::Other("image/png, 3 KB".into());
        assert_eq!(contents.get("a", None, None), &expected);
    }
}
