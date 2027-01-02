//! What the three formats have in common when they send a conversation.

use std::{borrow::Cow, collections::HashMap, io, sync::Arc};

use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_core::{
    agent::instead_of,
    blob::{BlobId, Blobs},
    message::{AssistantMessage, AssistantPart, Author, Message, Part, ToolResult, UserMessage},
};
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{
    Input,
    effort::{Change, Efforts, is_reply},
};

/// An entry of the history as one API gets to see it.
pub(super) enum Entry<'a> {
    User(Vec<Piece<'a>>),
    /// A reply with the same [mark](crate::Model::mark). It goes back exactly as it came.
    Original(&'a RawValue),
    /// A reply with another one, or whose original is gone, or whose thoughts the server [would
    /// refuse](crate::Model::binds_thoughts). Its thinking is left out, because only the original can carry it.
    Rebuilt {
        text: String,
        calls: Vec<Call<'a>>,
    },
    Result {
        id: Cow<'a, str>,
        pieces: Vec<Piece<'a>>,
        is_error: bool,
    },
    /// Directly before the first message that it counts for.
    NewEffort(Change<'a>),
    /// Everything before it was in an earlier request to this model, and nothing else.
    EarlierRequest {
        /// Whether much has come since then, or another reply.
        is_far: bool,
    },
}

pub(super) struct Call<'a> {
    pub id: Cow<'a, str>,
    pub name: &'a str,
    pub arguments: &'a str,
}

/// Text is never empty, because Claude refuses that.
pub(super) enum Piece<'a> {
    Text(Cow<'a, str>),
    Image(File<'a>),
    /// Only for models that [hear](super::hears).
    Recording(File<'a>),
}

/// Turns a conversation into entries that are valid in every API.
///
/// All APIs want the results of a reply's calls directly after it. So messages that arrived
/// between two results go behind them, and a result that's missing is replaced by a note.
pub(super) fn entries<'a>(input: &Input<'a>, efforts: &Efforts<'a>) -> Vec<Entry<'a>> {
    let (history, files) = (&input.request.history, input.files);
    let mark = input.model.mark();
    // What's in front of the older ones has changed since then.
    let readable_from = match input.model.binds_thoughts() {
        true => input.request.started_with,
        false => 0,
    };
    let mut entries = Vec::with_capacity(history.len());
    let mut open = Open::default();
    let mut changes = efforts.changes.iter().copied().peekable();
    for (index, message) in history.iter().enumerate() {
        let is_reply_here = is_reply(message);
        if is_reply_here {
            open.close(&mut entries);
        }
        if efforts.ends.contains(&index) && open.calls.is_empty() {
            let since = &history[index..];
            let replies = since.iter().filter(|message| is_reply(message)).count();
            let is_far = since.len() > 10 || replies > usize::from(is_reply_here);
            entries.push(Entry::EarlierRequest { is_far });
        }
        while let Some(change) = changes.next_if(|change| change.from <= index) {
            entries.push(Entry::NewEffort(change));
        }
        match &**message {
            Message::User(message) => {
                open.waiting.push(Entry::User(said(message, files)));
                if open.calls.is_empty() {
                    entries.append(&mut open.waiting);
                }
            }
            Message::Assistant(reply) => {
                let mark = (index >= readable_from).then_some(&*mark);
                entries.extend(open.reply(reply, mark));
            }
            Message::ToolResult(result) => open.result(result, files, &mut entries),
        }
    }
    open.close(&mut entries);
    entries.extend(changes.map(Entry::NewEffort));
    entries
}

/// The calls of the last reply that have no result yet, and what has to wait for them.
#[derive(Default)]
struct Open<'a> {
    /// The ID of each call, and the one it's sent with.
    calls: Vec<(&'a str, Cow<'a, str>)>,
    waiting: Vec<Entry<'a>>,
    ids: Ids<'a>,
}

impl<'a> Open<'a> {
    /// An original needs this mark.
    fn reply(&mut self, reply: &'a AssistantMessage, mark: Option<&str>) -> Option<Entry<'a>> {
        let original = reply.native.as_ref();
        let original = original.filter(|native| Some(&*native.api) == mark);
        let mut texts = Vec::new();
        let mut calls = Vec::new();
        for part in &reply.parts {
            match part {
                AssistantPart::Text(text) if !text.trim().is_empty() => texts.push(text.as_str()),
                AssistantPart::ToolCall(call) => {
                    let id = if original.is_some() {
                        self.ids.keep(&call.id)
                    } else {
                        self.ids.fitting(&call.id)
                    };
                    self.calls.push((&call.id, id.clone()));
                    calls.push(Call {
                        id,
                        name: &call.name,
                        arguments: &call.arguments,
                    });
                }
                _ => {}
            }
        }
        match original {
            Some(original) => Some(Entry::Original(&original.body)),
            None if texts.is_empty() && calls.is_empty() => None,
            None => Some(Entry::Rebuilt {
                text: texts.join("\n\n"),
                calls,
            }),
        }
    }

    fn result(&mut self, result: &'a ToolResult, files: &'a Files, entries: &mut Vec<Entry<'a>>) {
        let call = self.calls.iter().position(|(id, _)| *id == result.call_id);
        let Some(call) = call else {
            tracing::error!("a tool result without a call was left out");
            return;
        };
        entries.push(Entry::Result {
            id: self.calls.remove(call).1,
            pieces: pieces(&result.parts, files),
            is_error: result.is_error,
        });
        if self.calls.is_empty() {
            entries.append(&mut self.waiting);
        }
    }

    fn close(&mut self, entries: &mut Vec<Entry<'a>>) {
        for (_, id) in self.calls.drain(..) {
            tracing::error!("a tool call has no result");
            entries.push(Entry::Result {
                id,
                pieces: vec![Piece::Text(
                    "The result of this call is missing. Check what it did before you repeat it."
                        .into(),
                )],
                is_error: true,
            });
        }
        entries.append(&mut self.waiting);
    }
}

fn said<'a>(message: &'a UserMessage, files: &'a Files) -> Vec<Piece<'a>> {
    let mut pieces = pieces(&message.parts, files);
    if message.author == Author::Sepulkit {
        for piece in &mut pieces {
            if let Piece::Text(text) = piece {
                *text = Cow::Owned(note(text));
            }
        }
    }
    pieces
}

/// Models only know user messages, so a note from Sepulkit has to say what it is.
pub(super) fn note(text: &str) -> String {
    format!(
        "<note from=\"Sepulkit\">\n\
         This is an automatic note from Sepulkit, the program you run in. The user didn't write it.\n\
         \n\
         {text}\n\
         </note>"
    )
}

fn pieces<'a>(parts: &'a [Part], files: &'a Files) -> Vec<Piece<'a>> {
    let data = |blob| files.data.get(blob)?.as_deref();
    let pieces = parts.iter().map(|part| match part {
        Part::Text(text) => Piece::Text(text.into()),
        Part::Image { blob, media_type } => match data(blob) {
            Some(data) => Piece::Image(File { media_type, data }),
            None => Piece::Text("[This image is no longer available.]".into()),
        },
        Part::File {
            blob, media_type, ..
        } if files.hears && part.is_recording() => match data(blob) {
            Some(data) => Piece::Recording(File { media_type, data }),
            None => Piece::Text("[This recording is no longer available.]".into()),
        },
        Part::File { .. } => Piece::Text(instead_of(part).into()),
    });
    pieces
        .filter(|piece| !matches!(piece, Piece::Text(text) if text.trim().is_empty()))
        .collect()
}

/// Finds IDs for calls that every API accepts. The same history always gets the same ones.
#[derive(Default)]
struct Ids<'a> {
    /// How often each came up. Some servers number their calls anew in every reply.
    count: HashMap<&'a str, usize>,
}

impl<'a> Ids<'a> {
    /// An original can't be changed.
    fn keep(&mut self, id: &'a str) -> Cow<'a, str> {
        *self.count.entry(id).or_default() += 1;
        id.into()
    }

    /// Claude accepts only a few characters and no ID twice, and OpenAI at most 64 characters.
    fn fitting(&mut self, id: &'a str) -> Cow<'a, str> {
        let count = self.count.entry(id).or_default();
        *count += 1;
        let is_simple = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-';
        if *count == 1 && (1..=64).contains(&id.len()) && id.bytes().all(is_simple) {
            return id.into();
        }
        let hash = Sha256::digest(format!("{id} {count}"));
        let hash = hash[..16].iter().map(|byte| format!("{byte:02x}"));
        format!("call_{}", hash.collect::<String>()).into()
    }
}

/// The images and recordings of a conversation, ready to be sent.
#[derive(Default)]
pub(crate) struct Files {
    data: HashMap<BlobId, Option<String>>,
    /// See [`hears`](super::hears).
    hears: bool,
}

impl Files {
    /// Reads them from disk, so it blocks.
    ///
    /// Something that's gone for good doesn't fail, because then the session could never go on.
    pub fn load(history: &[Arc<Message>], hears: bool, blobs: &dyn Blobs) -> io::Result<Self> {
        let mut data = HashMap::new();
        let parts = history.iter().flat_map(|message| message.parts());
        let parts = parts.filter(|part| hears || matches!(part, Part::Image { .. }));
        for blob in parts.filter_map(Part::blob) {
            if data.contains_key(blob) {
                continue;
            }
            let content = match blobs.read(blob) {
                Ok(content) => Some(BASE64_STANDARD.encode(content)),
                Err(reason)
                    if matches!(
                        reason.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    ) =>
                {
                    tracing::error!(%blob, %reason, "an image or a recording is gone");
                    None
                }
                Err(reason) => return Err(reason),
            };
            data.insert(blob.clone(), content);
        }
        Ok(Self { data, hears })
    }
}

pub(super) struct File<'a> {
    pub media_type: &'a str,
    /// In Base64.
    pub data: &'a str,
}

impl File<'_> {
    /// Its content as an address. Written directly into the request, because it can be large.
    pub fn url<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!(
            "data:{};base64,{}",
            self.media_type, self.data
        ))
    }
}

/// For fields that take a [`File`] as an address.
#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct FileUrl<'a>(#[serde(serialize_with = "File::url")] pub File<'a>);
