//! Large content that clients fetch when they need it. Turns only have references to it.

use std::{
    fmt::{self, Write},
    thread,
    time::{Duration, Instant},
};

use ahp_types::{
    commands::{ContentEncoding, ResourceReadParams, ResourceReadResult},
    common::Uri,
    errors::ahp_error_codes as code,
};
use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_core::{
    agent::Item,
    blob::BlobId,
    id::{ExecutionId, PromptId, SessionId},
    message::Part,
};
use sepulkit_link::{devices::Rights, extension};
use sepulkit_store::{Reader, Store, StoreError};
use uuid::Uuid;

use crate::{files, host::Host, rpc::Fault};

const SCHEME: &str = "x-sepulkit-content:/";

const JSON: &str = "application/json";
const TEXT: &str = "text/plain";

/// A conversation on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Talk {
    pub session: SessionId,
    /// Missing if it's the one with the agent of the session, and not another one in there.
    pub branch: Option<SessionId>,
}

impl Talk {
    pub fn read(self, store: &Store) -> Result<Reader, StoreError> {
        match self.branch {
            Some(branch) => store.branch(self.session, branch),
            None => store.read(self.session),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let id = |text: &str| Uuid::try_parse(text).ok().map(SessionId);
        let (session, branch) = match text.split_once('.') {
            Some((session, branch)) => (session, Some(id(branch)?)),
            None => (text, None),
        };
        let session = id(session)?;
        Some(Self { session, branch })
    }
}

impl From<SessionId> for Talk {
    fn from(session: SessionId) -> Self {
        let branch = None;
        Self { session, branch }
    }
}

impl fmt::Display for Talk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.session)?;
        match self.branch {
            Some(branch) => write!(f, ".{branch}"),
            None => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// The arguments of a call. They're with the turn, so it takes both to find them.
    Input {
        talk: Talk,
        turn: PromptId,
        call: ExecutionId,
    },
    /// What a call has told the model.
    Output {
        talk: Talk,
        call: ExecutionId,
    },
    /// What a call has for the user interface, as JSON.
    Details {
        talk: Talk,
        call: ExecutionId,
    },
    Blob(BlobId),
    /// An image that nobody could find any more when a session of another program was copied.
    Missing,
    /// The same for one that an answer names.
    NotFound,
}

impl Content {
    pub fn uri(&self) -> Uri {
        match self {
            Self::Input { talk, turn, call } => format!("{SCHEME}input/{talk}/{turn}/{call}"),
            Self::Output { talk, call } => format!("{SCHEME}output/{talk}/{call}"),
            Self::Details { talk, call } => format!("{SCHEME}details/{talk}/{call}"),
            Self::Blob(id) => format!("{SCHEME}blob/{id}"),
            Self::Missing => extension::MISSING.into(),
            Self::NotFound => extension::NOT_FOUND.into(),
        }
    }

    pub fn parse(uri: &str) -> Option<Self> {
        // The rest is for clients, see `ImageInText`.
        let address = uri.split('?').next().unwrap_or(uri);
        match address {
            extension::MISSING => return Some(Self::Missing),
            extension::NOT_FOUND => return Some(Self::NotFound),
            _ => {}
        }
        let parts: Vec<&str> = address.strip_prefix(SCHEME)?.split('/').collect();
        let id = |text: &str| Uuid::try_parse(text).ok();
        Some(match parts[..] {
            ["input", talk, turn, call] => Self::Input {
                talk: Talk::parse(talk)?,
                turn: PromptId(id(turn)?),
                call: ExecutionId(id(call)?),
            },
            ["output", talk, call] => Self::Output {
                talk: Talk::parse(talk)?,
                call: ExecutionId(id(call)?),
            },
            ["details", talk, call] => Self::Details {
                talk: Talk::parse(talk)?,
                call: ExecutionId(id(call)?),
            },
            ["blob", id] => Self::Blob(BlobId(id.to_owned())),
            _ => return None,
        })
    }

    /// The session that has it. `None` if it could be any.
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Self::Input { talk, .. } | Self::Output { talk, .. } | Self::Details { talk, .. } => {
                Some(talk.session)
            }
            Self::Blob(_) | Self::Missing | Self::NotFound => None,
        }
    }

    /// The content and its type. Blocks.
    fn read(&self, store: &Store) -> Result<(Vec<u8>, String), Fault> {
        let gone = || Fault::new(code::NOT_FOUND, "This content doesn't exist any more.");
        let result =
            |talk: &Talk, call: &ExecutionId| talk.read(store)?.call(*call)?.ok_or_else(gone);
        match self {
            Self::Input { talk, turn, call } => {
                let turn = talk.read(store)?.turn(*turn)?.ok_or_else(gone)?;
                let arguments = turn.items.into_iter().find_map(|item| match item {
                    Item::Call(found) if found.id == *call => Some(found.arguments),
                    _ => None,
                });
                let arguments = arguments.ok_or_else(gone)?;
                Ok((arguments.into_bytes(), JSON.into()))
            }
            Self::Output { talk, call } => {
                let mut text = String::new();
                for part in result(talk, call)?.parts {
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
            Self::Details { talk, call } => {
                let details = result(talk, call)?.details;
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
            Self::Missing => {
                let message = "It was gone already when Sepulkit copied this session.";
                Err(Fault::new(code::NOT_FOUND, message))
            }
            Self::NotFound => {
                let message = "Sepulkit didn't find this image.";
                Err(Fault::new(code::NOT_FOUND, message))
            }
        }
    }
}

/// How long somebody waits for an image that an import may still bring.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// Answers AHP's `resourceRead`. Blocks.
pub fn read(
    host: &Host,
    params: &ResourceReadParams,
    rights: Rights,
) -> Result<ResourceReadResult, Fault> {
    let Some(content) = Content::parse(&params.uri) else {
        if rights == Rights::Full {
            return files::read(host.store.folder(), params);
        }
        let message = "This device may only see what belongs to a session.";
        return Err(Fault::new(code::PERMISSION_DENIED, message));
    };
    let start = Instant::now();
    let (bytes, content_type) = loop {
        let is_blob = matches!(content, Content::Blob(_));
        let is_coming = || is_blob && host.imports.is_any_coming();
        match content.read(&host.store) {
            Err(_) if is_coming() && start.elapsed() < LONGEST_WAIT => {
                thread::sleep(Duration::from_millis(50));
            }
            read => break read?,
        }
    };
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
        let branch = Talk {
            session,
            branch: Some(SessionId::new()),
        };
        for talk in [session.into(), branch] {
            let turn = PromptId::new();
            let all = [
                Content::Input { talk, turn, call },
                Content::Output { talk, call },
                Content::Details { talk, call },
                Content::Blob(BlobId("ab12".into())),
                Content::Missing,
                Content::NotFound,
            ];
            for content in all {
                let with_more = format!("{}?address=a/b", content.uri());
                assert_eq!(Content::parse(&with_more), Some(content.clone()));
                assert_eq!(Content::parse(&content.uri()), Some(content));
            }
        }
        for uri in [
            "file:///etc/passwd",
            "x-sepulkit-content:/output/1/2",
            SCHEME,
        ] {
            assert_eq!(Content::parse(uri), None, "{uri}");
        }
    }
}
