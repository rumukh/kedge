//! Large content that clients fetch when they need it. Turns only have references to it.

use std::{
    fmt::{self, Write},
    sync::Arc,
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
use sepulkit_link::{
    changes::latest,
    devices::Rights,
    extension::{self, ImageExtra, ReadImage, SmallerImage},
};
use sepulkit_store::{Reader, Store, StoreError};
use sepulkit_tools::{media::type_of_recording, pictures::shrink};
use uuid::Uuid;

use crate::{files, host::Host, rpc::Fault, session::changes};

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
    /// What has changed in a turn and what was checked since, as JSON, or the same for the whole session up to there.
    Changes {
        talk: Talk,
        turn: PromptId,
        is_whole: bool,
    },
    /// What's different in one of those files, if that's too much for the list. The numbers count from 0.
    Difference {
        talk: Talk,
        turn: PromptId,
        is_whole: bool,
        file: usize,
        at: usize,
    },
    /// The same for the last turn, or for everything up to now. It may still be running. `call` is the one of its agent
    /// that wants to know it.
    LatestChanges {
        session: SessionId,
        is_whole: bool,
        call: Option<ExecutionId>,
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
            Self::Changes {
                talk,
                turn,
                is_whole,
            } => format!("{SCHEME}changes/{talk}/{turn}/{}", what(*is_whole)),
            Self::Difference {
                talk,
                turn,
                is_whole,
                file,
                at,
            } => {
                let what = what(*is_whole);
                format!("{SCHEME}changes/{talk}/{turn}/{what}/{file}/{at}")
            }
            Self::LatestChanges {
                session,
                is_whole,
                call,
            } => {
                let call = call.map(|call| call.to_string());
                latest(&session.to_string(), *is_whole, call.as_deref())
            }
            Self::Blob(id) => format!("{}{id}", extension::BLOB),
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
            ["changes", talk, turn, what] => Self::Changes {
                talk: Talk::parse(talk)?,
                turn: PromptId(id(turn)?),
                is_whole: is_whole(what)?,
            },
            ["changes", talk, turn, what, file, at] => Self::Difference {
                talk: Talk::parse(talk)?,
                turn: PromptId(id(turn)?),
                is_whole: is_whole(what)?,
                file: file.parse().ok()?,
                at: at.parse().ok()?,
            },
            ["latest-changes", session, what] => Self::LatestChanges {
                session: SessionId(id(session)?),
                is_whole: is_whole(what)?,
                call: None,
            },
            ["latest-changes", session, what, call] => Self::LatestChanges {
                session: SessionId(id(session)?),
                is_whole: is_whole(what)?,
                call: Some(ExecutionId(id(call)?)),
            },
            ["blob", id] => Self::Blob(BlobId(id.to_owned())),
            _ => return None,
        })
    }

    /// The session that has it. `None` if it could be any.
    pub fn session(&self) -> Option<SessionId> {
        match self {
            Self::Input { talk, .. }
            | Self::Output { talk, .. }
            | Self::Details { talk, .. }
            | Self::Changes { talk, .. }
            | Self::Difference { talk, .. } => Some(talk.session),
            Self::LatestChanges { session, .. } => Some(*session),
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
                        // Programs take the others for images, and so much of an ID is enough for all.
                        Part::File { ref blob, .. } => {
                            let what = if part.is_recording() {
                                "recording"
                            } else {
                                "file"
                            };
                            _ = write!(text, "[{what} {}]", blob.short());
                        }
                    }
                }
                Ok((text.into_bytes(), TEXT.into()))
            }
            Self::Details { talk, call } => {
                let details = result(talk, call)?.details;
                Ok((details.to_string().into_bytes(), JSON.into()))
            }
            Self::Changes {
                talk,
                turn,
                is_whole,
            } => {
                let reader = talk.read(store)?;
                let list = changes::list(&reader, *talk, *turn, *is_whole)?;
                let mut list = list.ok_or_else(gone)?;
                changes::shorten(&mut list, *talk, *turn, *is_whole);
                let list = serde_json::to_vec(&list);
                let list = list.map_err(|error| Fault::internal(error.to_string()))?;
                Ok((list, JSON.into()))
            }
            Self::Difference {
                talk,
                turn,
                is_whole,
                file,
                at,
            } => {
                let reader = talk.read(store)?;
                let list = changes::list(&reader, *talk, *turn, *is_whole)?;
                let list = list.ok_or_else(gone)?;
                let file = list.files.into_iter().chain(list.others).nth(*file);
                let difference = file.and_then(|file| file.differences.into_iter().nth(*at));
                let diff = difference.and_then(|it| it.diff).ok_or_else(gone)?;
                Ok((diff.into_bytes(), TEXT.into()))
            }
            // Only the session knows that, see `find`.
            Self::LatestChanges { .. } => Err(gone()),
            Self::Blob(id) => {
                let content = store.blobs().read(id).map_err(|error| {
                    tracing::debug!(%error, "couldn't read a blob");
                    gone()
                })?;
                let media_type = image_type(&content).or_else(|| type_of_recording(&content));
                let media_type = media_type.unwrap_or("application/octet-stream");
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

/// The last part of an address.
fn what(is_whole: bool) -> &'static str {
    if is_whole { "session" } else { "turn" }
}

fn is_whole(what: &str) -> Option<bool> {
    match what {
        "turn" => Some(false),
        "session" => Some(true),
        _ => None,
    }
}

/// How long somebody waits for an image that an import may still bring.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// Answers AHP's `resourceRead`. Blocks.
pub fn read(
    host: &Arc<Host>,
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
    let (bytes, content_type) = find(host, &content)?;
    let size = bytes.len() as u64;
    let (start, length) = Range::of(params)?.within(size);
    // Both fit, because all of it is in the memory.
    let wanted = &bytes[start as usize..][..length as usize];
    Ok(answer(params, wanted, size, Some(content_type)))
}

/// Answers [`READ_IMAGE`](extension::READ_IMAGE). Blocks.
pub fn read_image(host: &Arc<Host>, params: &ReadImage) -> Result<SmallerImage, Fault> {
    let content = Content::parse(&params.uri).filter(|content| content.session().is_none());
    let Some(content) = content else {
        return Err(Fault::invalid("This isn't the address of an image."));
    };
    let (bytes, _) = find(host, &content)?;
    let smaller = shrink(bytes, (params.width, params.height)).map_err(Fault::invalid)?;
    let (width, height) = smaller.size;
    Ok(SmallerImage {
        data: BASE64_STANDARD.encode(&smaller.bytes),
        content_type: smaller.media_type.into(),
        size: ImageExtra { width, height },
    })
}

/// The bytes of a content, and what they are. If it's an image that an import may still bring, this
/// waits for it. The same goes for what has changed in a turn, if somebody is still looking at that.
fn find(host: &Arc<Host>, content: &Content) -> Result<(Vec<u8>, String), Fault> {
    match content {
        Content::Changes { talk, turn, .. } | Content::Difference { talk, turn, .. } => {
            changes::wait(host, *talk, *turn)?;
        }
        Content::LatestChanges {
            session,
            is_whole,
            call,
        } => {
            let list = changes::latest(host, *session, *is_whole, *call)?;
            let list = serde_json::to_vec(&list);
            let list = list.map_err(|error| Fault::internal(error.to_string()))?;
            return Ok((list, JSON.into()));
        }
        _ => {}
    }
    let start = Instant::now();
    let is_blob = matches!(content, Content::Blob(_));
    let is_coming = || is_blob && host.imports.is_any_coming();
    loop {
        match content.read(&host.store) {
            Err(_) if is_coming() && start.elapsed() < LONGEST_WAIT => {
                thread::sleep(Duration::from_millis(50));
            }
            read => return read,
        }
    }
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
                Content::Changes {
                    talk,
                    turn,
                    is_whole: true,
                },
                Content::Difference {
                    talk,
                    turn,
                    is_whole: false,
                    file: 12,
                    at: 0,
                },
                Content::LatestChanges {
                    session,
                    is_whole: false,
                    call: Some(call),
                },
                Content::LatestChanges {
                    session,
                    is_whole: true,
                    call: None,
                },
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
