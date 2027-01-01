//! How many bytes a request has, and what goes out if those are too many.
//!
//! That's something else than its [tokens](super::context). For a model, an image with 3 MB is no more
//! than one with 50 KB, and a long recording is less than a few pages of text. But all of them are in the
//! body of every request, as Base64, and no server takes a body of any size. So a request can be too large
//! although it has few tokens.
//!
//! A summary would be no help then, because the text is the smallest part. So only such content goes out,
//! and in its place is how the agent gets it back. All text stays as it is.
//!
//! That takes a fresh stretch, and no server has anything of it in its cache. So it comes late, and then
//! a lot goes out at once.
//!
//! A server also takes only so many minutes of sound, and speech can have very few bytes. The same helps
//! then, so a recording that's long counts as if it had more of them.

use std::sync::Arc;

use super::{
    Setup,
    context::{Others, family, fixed_size},
    input::ModelChoice,
    state::State,
    words,
};
use crate::{
    blob::{BlobId, SizeOf},
    message::{AssistantPart, Author, Message, Part},
    tool::ToolSpec,
};

/// What a server takes if nobody knows. Nearly all that we know take this much.
const UNKNOWN: u64 = 32 << 20;
/// Every server takes this much. If one has refused less, something else was wrong with it, and that
/// passes. After it, the agent wants to see images again.
const LEAST: u64 = 2 << 20;
/// What was new in so many of the last requests is [recent](Age::Recent).
const RECENT: u32 = 2;
/// What the format adds to each text and to each content, more or less.
const AROUND: u64 = 150;
/// The only models that can hear take so much sound in a request, in milliseconds. That's what OpenAI says.
const MOST_SOUND: u64 = 23 * 60_000;

/// How many bytes a request may have.
struct Room {
    /// With more than this, a fresh stretch starts.
    most: u64,
    /// That one has at most this many, so that the next one isn't needed soon.
    after: u64,
}

impl Room {
    fn of(state: &State) -> Self {
        let carried = &state.carried;
        let model = &carried.model;
        // Now even less was too much, so nothing stays that could be the reason.
        if carried.trouble.too_large > 1 {
            return Self { most: 0, after: 0 };
        }
        // It takes less than that, but nobody knows how much.
        let refused = carried.refused_bytes.get(family(&model.model));
        let refused = refused.map_or(u64::MAX, |bytes| (bytes / 4 * 3).max(LEAST));
        let takes = model.max_request_bytes.unwrap_or(UNKNOWN).min(refused);
        Self {
            // The rest is for mistakes in what we count.
            most: takes / 10 * 9,
            after: takes / 3,
        }
    }
}

/// What goes out first comes first here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Age {
    Old,
    /// Old as well, but the user has attached it. It says what they want, and the agent can't just take
    /// another screenshot of that.
    OfUser,
    /// The agent is probably still working with it.
    Recent,
    /// No model has got it yet. So it only goes out if the server wouldn't take it.
    New,
}

/// Something in a history that's sent as Base64.
struct Content {
    age: Age,
    /// As many as it has, or as many as its [share of the time](MOST_SOUND) is worth.
    bytes: u64,
    /// The places of the message, and of the part in it.
    at: (usize, usize),
}

/// All that this model gets, in the order in which it would go out.
fn contents(history: &[Arc<Message>], model: &ModelChoice, size_of: &SizeOf) -> Vec<Content> {
    let takes = model.max_request_bytes.unwrap_or(UNKNOWN);
    let size = |part: &Part, blob: &BlobId| {
        // If it's gone, the model gets a short text.
        let bytes = size_of(blob).unwrap_or(0).div_ceil(3) * 4;
        // It takes as much room as it has of the time or of the bytes, whichever is more.
        let share = match part {
            Part::File {
                millis: Some(millis),
                ..
            } if bytes > 0 => takes.saturating_mul(*millis) / MOST_SOUND,
            _ => 0,
        };
        bytes.max(share) + AROUND
    };
    let mut found = Vec::new();
    // In how many requests it was so far.
    let mut requests = 0;
    for (place, message) in history.iter().enumerate().rev() {
        let (parts, is_from_user) = match &**message {
            Message::User(message) => (&message.parts, message.author == Author::User),
            Message::ToolResult(result) => (&result.parts, false),
            Message::Assistant(_) => {
                requests += 1;
                continue;
            }
        };
        let age = match requests {
            0 => Age::New,
            1..=RECENT => Age::Recent,
            _ if is_from_user => Age::OfUser,
            _ => Age::Old,
        };
        for (number, part) in parts.iter().enumerate().rev() {
            let blob = part.blob().filter(|_| model.takes(part));
            found.extend(blob.map(|blob| Content {
                age,
                bytes: size(part, blob),
                at: (place, number),
            }));
        }
    }
    found.reverse();
    found.sort_by_key(|content| content.age);
    found
}

/// Whether the next request has anything else than text.
pub(super) fn has_content(state: &State) -> bool {
    let model = &state.carried.model;
    let mut messages = state.history.iter();
    messages.any(|message| {
        let parts = match &**message {
            Message::User(message) => &message.parts,
            Message::ToolResult(result) => &result.parts,
            Message::Assistant(_) => return false,
        };
        let mut parts = parts.iter();
        parts.any(|part| part.blob().is_some() && model.takes(part))
    })
}

/// What a text has in JSON. Quotes, backslashes and the ends of lines take two bytes each there.
fn as_json(bytes: usize) -> u64 {
    bytes as u64 / 4 * 5 + AROUND
}

fn texts(history: &[Arc<Message>]) -> u64 {
    let of_parts = |parts: &[Part]| {
        let texts = parts.iter().filter_map(|part| match part {
            Part::Text(text) => Some(as_json(text.len())),
            _ => None,
        });
        texts.sum::<u64>()
    };
    let sizes = history.iter().map(|message| match &**message {
        Message::User(message) => of_parts(&message.parts),
        Message::ToolResult(result) => of_parts(&result.parts),
        Message::Assistant(reply) => {
            let written = reply.parts.iter().map(|part| match part {
                AssistantPart::Text(text) => as_json(text.len()),
                AssistantPart::ToolCall(call) => as_json(call.name.len() + call.arguments.len()),
                AssistantPart::Thinking(_) => 0,
            });
            // It's one or the other. The original is JSON already, and has the thinking, too.
            let native = reply.native.as_ref().map_or(0, |it| it.body.get().len());
            written.sum::<u64>().max(native as u64)
        }
    });
    sizes.sum()
}

fn size(system: &str, tools: &[ToolSpec], history: &[Arc<Message>], contents: &[Content]) -> u64 {
    let contents = contents.iter().map(|content| content.bytes);
    as_json(fixed_size(system, tools)) + texts(history) + contents.sum::<u64>()
}

/// How many bytes the next request has if nothing goes out.
pub(super) fn of_request(state: &State, size_of: &SizeOf) -> u64 {
    let contents = contents(&state.history, &state.carried.model, size_of);
    let head = state.stretch.as_ref();
    let (system, tools) = head.map_or(("", &[][..]), |head| (&*head.system, &*head.tools));
    size(system, tools, &state.history, &contents)
}

/// Whether those are too many, and something could go out. Text gets shorter in other ways.
pub(super) fn are_too_many(state: &State, size_of: &SizeOf) -> bool {
    has_content(state) && of_request(state, size_of) > Room::of(state).most
}

/// Makes a fresh stretch small enough if it has too many bytes. Returns what went out.
pub(super) fn take_out(
    history: &mut [Arc<Message>],
    state: &State,
    setup: &Setup,
    size_of: &SizeOf,
) -> Others {
    let contents = contents(history, &state.carried.model, size_of);
    let mut size = size(&setup.system, &setup.tools, history, &contents);
    let room = Room::of(state);
    let mut others = Others::default();
    if size <= room.most {
        return others;
    }
    for content in contents {
        let is_new = content.age == Age::New;
        if size <= if is_new { room.most } else { room.after } {
            break;
        }
        let (message, part) = content.at;
        let parts = match Arc::make_mut(&mut history[message]) {
            Message::User(message) => &mut message.parts,
            Message::ToolResult(result) => &mut result.parts,
            Message::Assistant(_) => continue,
        };
        others.count(&parts[part]);
        parts[part] = Part::Text(words::content_cleared(&parts[part], is_new));
        size = size.saturating_sub(content.bytes);
    }
    others
}
