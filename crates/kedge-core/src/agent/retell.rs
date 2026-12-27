//! What has happened in a conversation, as one text.
//!
//! Whoever writes a summary usually gets the last request again, because the server still has it in
//! its cache. A model that takes over from another one would have to pay for all of it, and maybe it
//! doesn't even take that much. So it gets this instead.

use std::sync::Arc;

use super::{
    context::{shorten, text_tokens},
    state::tool_calls,
    words,
};
use crate::message::{AssistantMessage, AssistantPart, Author, Message, Part, ToolResult};

/// Longer texts are cut, in bytes.
const LONGEST_SAID: usize = 4_000;
const LONGEST_NOTE: usize = 1_000;
const LONGEST_ARGUMENTS: usize = 300;
/// How much there is of each output, in bytes. The first of these with which everything fits.
const LONGEST_OUTPUTS: [usize; 3] = [1_000, 200, 0];

struct Piece {
    text: String,
    is_summary: bool,
}

impl Piece {
    fn size(&self) -> u64 {
        text_tokens(self.text.len()) + 1
    }
}

/// Has at most about as many tokens as there's `room`. If that isn't enough for everything, what's
/// older is missing, but never the `summary` of what came before.
pub(super) fn retell(history: &[Arc<Message>], summary: Option<usize>, room: u64) -> String {
    let size = |pieces: &[Piece]| pieces.iter().map(Piece::size).sum::<u64>();
    // Half of the room is more than enough for one. That's in bytes.
    let longest_summary = usize::try_from(room.saturating_mul(7) / 6).unwrap_or(usize::MAX);
    let mut told = Vec::new();
    for longest_output in LONGEST_OUTPUTS {
        told = tell(history, summary, longest_summary, longest_output);
        if size(&told) <= room {
            break;
        }
    }
    let reserved = told.iter().filter(|piece| piece.is_summary);
    let mut left = room.saturating_sub(reserved.map(Piece::size).sum());
    let mut is_full = false;
    let mut kept = Vec::new();
    for piece in told.into_iter().rev() {
        if !piece.is_summary {
            if is_full {
                continue;
            }
            is_full = piece.size() > left;
            if is_full {
                kept.push(words::TOLD_GAP.to_owned());
                continue;
            }
            left -= piece.size();
        }
        kept.push(piece.text);
    }
    kept.reverse();
    kept.join("\n\n")
}

fn tell(
    history: &[Arc<Message>],
    summary: Option<usize>,
    longest_summary: usize,
    longest_output: usize,
) -> Vec<Piece> {
    let tell = |(index, message): (usize, &Arc<Message>)| {
        let is_summary = summary == Some(index);
        let text = match &**message {
            Message::User(message) => {
                let text = texts(&message.parts);
                match message.author {
                    Author::User => words::told_prompt(&shorten(&text, LONGEST_SAID)),
                    Author::Kedge if is_summary => {
                        words::told_note(&shorten(&text, longest_summary))
                    }
                    Author::Kedge => words::told_note(&shorten(&text, LONGEST_NOTE)),
                }
            }
            Message::Assistant(reply) => {
                let results = history[index + 1..].iter().map_while(|it| match &**it {
                    Message::ToolResult(result) => Some(result),
                    _ => None,
                });
                step(reply, results, longest_output)
            }
            // It's told with its call.
            Message::ToolResult(_) => return None,
        };
        Some(Piece { text, is_summary })
    };
    history.iter().enumerate().filter_map(tell).collect()
}

/// A reply and what came of its calls. The results have the same order, and nothing else says which
/// is which, because some servers give all calls the same ID.
fn step<'a>(
    reply: &AssistantMessage,
    mut results: impl Iterator<Item = &'a ToolResult>,
    longest_output: usize,
) -> String {
    let said = reply.parts.iter().filter_map(|part| match part {
        AssistantPart::Text(text) if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    });
    let said = said.collect::<Vec<_>>().join("\n\n");
    let mut lines = Vec::new();
    if !said.is_empty() {
        lines.push(words::told_reply(&shorten(&said, LONGEST_SAID)));
    }
    lines.extend(tool_calls(reply).map(|call| {
        let result = results.next();
        let output = match result {
            Some(result) if longest_output > 0 => {
                shorten(texts(&result.parts).trim(), longest_output)
            }
            _ => String::new(),
        };
        let arguments = shorten(&call.arguments, LONGEST_ARGUMENTS);
        let has_failed = result.is_some_and(|result| result.is_error);
        words::told_call(&call.name, &arguments, &output, has_failed)
    }));
    lines.join("\n\n")
}

fn texts(parts: &[Part]) -> String {
    let texts = parts.iter().map(|part| match part {
        Part::Text(text) => text,
        Part::Image { .. } => words::TOLD_IMAGE,
    });
    texts.collect::<Vec<_>>().join("\n")
}
