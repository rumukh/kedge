//! Large content that clients fetch when they need it. Turns only have references to it.

use std::fmt::Write;

use ahp_types::{
    commands::{ContentEncoding, ResourceReadParams, ResourceReadResult},
    common::Uri,
    errors::ahp_error_codes as code,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use kedge_core::{
    agent::Item,
    blob::BlobId,
    id::{ExecutionId, PromptId, SessionId},
    message::Part,
};
use kedge_link::devices::Rights;
use kedge_store::Store;
use uuid::Uuid;

use crate::{files, rpc::Fault};

const SCHEME: &str = "x-kedge-content:/";

const JSON: &str = "application/json";
const TEXT: &str = "text/plain";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// The arguments of a call. They're with the turn, so it takes both to find them.
    Input {
        session: SessionId,
        turn: PromptId,
        call: ExecutionId,
    },
    /// What a call has told the model.
    Output {
        session: SessionId,
        call: ExecutionId,
    },
    /// What a call has for the user interface, as JSON.
    Details {
        session: SessionId,
        call: ExecutionId,
    },
    Blob(BlobId),
}

impl Content {
    pub fn uri(&self) -> Uri {
        match self {
            Self::Input {
                session,
                turn,
                call,
            } => format!("{SCHEME}input/{session}/{turn}/{call}"),
            Self::Output { session, call } => format!("{SCHEME}output/{session}/{call}"),
            Self::Details { session, call } => format!("{SCHEME}details/{session}/{call}"),
            Self::Blob(id) => format!("{SCHEME}blob/{id}"),
        }
    }

    pub fn parse(uri: &str) -> Option<Self> {
        let parts: Vec<&str> = uri.strip_prefix(SCHEME)?.split('/').collect();
        let id = |text: &str| Uuid::try_parse(text).ok();
        Some(match parts[..] {
            ["input", session, turn, call] => Self::Input {
                session: SessionId(id(session)?),
                turn: PromptId(id(turn)?),
                call: ExecutionId(id(call)?),
            },
            ["output", session, call] => Self::Output {
                session: SessionId(id(session)?),
                call: ExecutionId(id(call)?),
            },
            ["details", session, call] => Self::Details {
                session: SessionId(id(session)?),
                call: ExecutionId(id(call)?),
            },
            ["blob", id] => Self::Blob(BlobId(id.to_owned())),
            _ => return None,
        })
    }

    /// The content and its type. Blocks.
    fn read(&self, store: &Store) -> Result<(Vec<u8>, String), Fault> {
        let gone = || Fault::new(code::NOT_FOUND, "This content doesn't exist any more.");
        let result = |session: &SessionId, call: &ExecutionId| {
            store.read(*session)?.call(*call)?.ok_or_else(gone)
        };
        match self {
            Self::Input {
                session,
                turn,
                call,
            } => {
                let turn = store.read(*session)?.turn(*turn)?.ok_or_else(gone)?;
                let arguments = turn.items.into_iter().find_map(|item| match item {
                    Item::Call(found) if found.id == *call => Some(found.arguments),
                    _ => None,
                });
                let arguments = arguments.ok_or_else(gone)?;
                Ok((arguments.into_bytes(), JSON.into()))
            }
            Self::Output { session, call } => {
                let mut text = String::new();
                for part in result(session, call)?.parts {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    match part {
                        Part::Text(part) => text.push_str(&part),
                        Part::Image { blob, .. } => {
                            _ = write!(text, "[{}]", Self::Blob(blob).uri());
                        }
                    }
                }
                Ok((text.into_bytes(), TEXT.into()))
            }
            Self::Details { session, call } => {
                let details = result(session, call)?.details;
                Ok((details.to_string().into_bytes(), JSON.into()))
            }
            Self::Blob(id) => {
                let content = store.blobs().read(id).map_err(|error| {
                    tracing::debug!(%error, "couldn't read a blob");
                    gone()
                })?;
                let media_type = image_type(&content).unwrap_or("application/octet-stream");
                Ok((content.into(), media_type.into()))
            }
        }
    }
}

/// Answers AHP's `resourceRead`. Blocks.
pub fn read(
    store: &Store,
    params: &ResourceReadParams,
    rights: Rights,
) -> Result<ResourceReadResult, Fault> {
    let Some(content) = Content::parse(&params.uri) else {
        if rights == Rights::Full {
            return files::read(store.folder(), params);
        }
        let message = "This device may only see what belongs to a session.";
        return Err(Fault::new(code::PERMISSION_DENIED, message));
    };
    let (bytes, content_type) = content.read(store)?;
    let size = bytes.len() as u64;
    let (start, length) = Range::of(params)?.within(size);
    // Both fit, because all of it is in the memory.
    let wanted = &bytes[start as usize..][..length as usize];
    Ok(answer(params, wanted, size, Some(content_type)))
}

/// The part that a client wants.
pub struct Range {
    start: u64,
    length: u64,
}

impl Range {
    pub fn of(params: &ResourceReadParams) -> Result<Self, Fault> {
        let read = |number: Option<i64>, usual: u64, name: &str| {
            let number = number.map_or(Ok(usual), u64::try_from);
            number.map_err(|_| Fault::invalid(format!("`{name}` can't be negative.")))
        };
        Ok(Self {
            start: read(params.position, 0, "position")?,
            length: read(params.length, u64::MAX, "length")?,
        })
    }

    /// Where it starts and how long it is, if there's so much of it.
    pub fn within(&self, size: u64) -> (u64, u64) {
        let start = self.start.min(size);
        (start, self.length.min(size - start))
    }
}

/// `wanted` is the part that the client wants, and `size` is how much there is.
pub fn answer(
    params: &ResourceReadParams,
    wanted: &[u8],
    size: u64,
    content_type: Option<String>,
) -> ResourceReadResult {
    let text = match params.encoding {
        Some(ContentEncoding::Base64) => None,
        _ => str::from_utf8(wanted).ok(),
    };
    let (data, encoding) = match text {
        Some(text) => (text.to_owned(), ContentEncoding::Utf8),
        None => (BASE64_STANDARD.encode(wanted), ContentEncoding::Base64),
    };
    let is_range = params.position.is_some() || params.length.is_some();
    let size = i64::try_from(size).ok();
    ResourceReadResult {
        data,
        encoding,
        content_type,
        size: size.filter(|_| is_range),
    }
}

/// The types of images that models can see, by how their files start.
pub fn image_type(content: &[u8]) -> Option<&'static str> {
    match content {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_leads_back_to_its_content() {
        let (session, call) = (SessionId::new(), ExecutionId::new());
        let all = [
            Content::Input {
                session,
                turn: PromptId::new(),
                call,
            },
            Content::Output { session, call },
            Content::Details { session, call },
            Content::Blob(BlobId("ab12".into())),
        ];
        for content in all {
            assert_eq!(Content::parse(&content.uri()), Some(content));
        }
        for uri in ["file:///etc/passwd", "x-kedge-content:/output/1/2", SCHEME] {
            assert_eq!(Content::parse(uri), None, "{uri}");
        }
    }
}
