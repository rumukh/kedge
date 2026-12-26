//! What the three formats have in common when they send a conversation.

use std::{borrow::Cow, collections::HashMap, io, sync::Arc};

use base64::{Engine, prelude::BASE64_STANDARD};
use kedge_core::{
    blob::{BlobId, Blobs},
    message::{AssistantMessage, AssistantPart, Author, Message, Part, ToolResult, UserMessage},
};
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::Api;

/// An entry of the history as one API gets to see it.
pub(super) enum Entry<'a> {
    User(Vec<Piece<'a>>),
    /// A reply that came over the same API. It goes back exactly as it came.
    Original(&'a RawValue),
    /// A reply that came over another API, or whose original is gone. Its thinking is left out,
    /// because only the original can carry it.
    Rebuilt {
        text: String,
        calls: Vec<Call<'a>>,
    },
    Result {
        id: Cow<'a, str>,
        pieces: Vec<Piece<'a>>,
        is_error: bool,
    },
}

pub(super) struct Call<'a> {
    pub id: Cow<'a, str>,
    pub name: &'a str,
    pub arguments: &'a str,
}

/// Text or an image. Text is never empty, because Claude refuses that.
pub(super) enum Piece<'a> {
    Text(Cow<'a, str>),
    Image(Image<'a>),
}

/// Turns a conversation into entries that are valid in every API.
///
/// All APIs want the results of a reply's calls directly after it. So messages that arrived
/// between two results go behind them, and a result that's missing is replaced by a note.
pub(super) fn entries<'a>(
    history: &'a [Arc<Message>],
    api: Api,
    images: &'a Images,
) -> Vec<Entry<'a>> {
    let mut entries = Vec::with_capacity(history.len());
    let mut open = Open::default();
    for message in history {
        match &**message {
            Message::User(message) => {
                open.waiting.push(Entry::User(said(message, images)));
                if open.calls.is_empty() {
                    entries.append(&mut open.waiting);
                }
            }
            Message::Assistant(reply) => {
                open.close(&mut entries);
                entries.extend(open.reply(reply, api));
            }
            Message::ToolResult(result) => open.result(result, images, &mut entries),
        }
    }
    open.close(&mut entries);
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
    fn reply(&mut self, reply: &'a AssistantMessage, api: Api) -> Option<Entry<'a>> {
        let original = reply
            .native
            .as_ref()
            .filter(|native| native.api == api.name());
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

    fn result(&mut self, result: &'a ToolResult, images: &'a Images, entries: &mut Vec<Entry<'a>>) {
        let call = self.calls.iter().position(|(id, _)| *id == result.call_id);
        let Some(call) = call else {
            tracing::error!("a tool result without a call was left out");
            return;
        };
        entries.push(Entry::Result {
            id: self.calls.remove(call).1,
            pieces: pieces(&result.parts, images),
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

fn said<'a>(message: &'a UserMessage, images: &'a Images) -> Vec<Piece<'a>> {
    let mut pieces = pieces(&message.parts, images);
    if message.author == Author::Kedge {
        for piece in &mut pieces {
            if let Piece::Text(text) = piece {
                *text = Cow::Owned(note(text));
            }
        }
    }
    pieces
}

/// Models only know user messages, so a note from Kedge has to say what it is.
fn note(text: &str) -> String {
    format!(
        "<note from=\"Kedge\">\n\
         This is an automatic note from Kedge, the program you run in. The user didn't write it.\n\
         \n\
         {text}\n\
         </note>"
    )
}

fn pieces<'a>(parts: &'a [Part], images: &'a Images) -> Vec<Piece<'a>> {
    let pieces = parts.iter().map(|part| match part {
        Part::Text(text) => Piece::Text(text.into()),
        Part::Image { blob, media_type } => match images.0.get(blob) {
            Some(Some(data)) => Piece::Image(Image { media_type, data }),
            _ => Piece::Text("[This image is no longer available.]".into()),
        },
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
/// The images of a conversation, ready to be sent.
#[derive(Default)]
pub(crate) struct Images(HashMap<BlobId, Option<String>>);

impl Images {
    /// Reads them from disk, so it blocks.
    ///
    /// An image that's gone for good doesn't fail, because then the session could never go on.
    pub fn load(history: &[Arc<Message>], blobs: &dyn Blobs) -> io::Result<Self> {
        let mut images = HashMap::new();
        for message in history {
            let parts = match &**message {
                Message::User(message) => &message.parts,
                Message::ToolResult(result) => &result.parts,
                Message::Assistant(_) => continue,
            };
            for part in parts {
                let Part::Image { blob, .. } = part else {
                    continue;
                };
                if images.contains_key(blob) {
                    continue;
                }
                let image = match blobs.read(blob) {
                    Ok(content) => Some(BASE64_STANDARD.encode(content)),
                    Err(reason)
                        if matches!(
                            reason.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                        ) =>
                    {
                        tracing::error!(%blob, %reason, "an image is gone");
                        None
                    }
                    Err(reason) => return Err(reason),
                };
                images.insert(blob.clone(), image);
            }
        }
        Ok(Self(images))
    }
}

pub(super) struct Image<'a> {
    pub media_type: &'a str,
    /// In Base64.
    pub data: &'a str,
}

impl Image<'_> {
    /// The image as an address. Written directly into the request, because images are large.
    pub fn url<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!(
            "data:{};base64,{}",
            self.media_type, self.data
        ))
    }
}

/// For fields that take an [`Image`] as an address.
#[derive(Serialize)]
#[serde(transparent)]
pub(super) struct ImageUrl<'a>(#[serde(serialize_with = "Image::url")] pub Image<'a>);
