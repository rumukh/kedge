//! What has happened in a conversation, as one text.
//!
//! Whoever writes a summary usually gets the last request again, because the server still has it in
//! its cache. A model that takes over from another one would have to pay for all of it, and maybe it
//! doesn't even take that much. After a long break, that's the same for every model. So it gets this
//! instead.
//!
//! What the user has [said](super::said) comes first, because nobody else knows it, and because
//! everything else gets shorter the less room there is. Only if that isn't enough either, the oldest
//! steps are missing.

use std::sync::Arc;

use super::{
    context::{shorten, text_tokens},
    said::{Said, Statement, is_gap},
    state::tool_calls,
    words,
};
use crate::message::{AssistantMessage, AssistantPart, Author, Message, Part, ToolResult};

/// How many bytes there are of each text at most.
struct Longest {
    /// What the agent has said.
    reply: usize,
    /// What Sepulkit has said.
    note: usize,
    arguments: usize,
    output: usize,
}

/// The first of these counts with which everything fits.
const LONGEST: [Longest; 7] = {
    const fn longest(reply: usize, note: usize, arguments: usize, output: usize) -> Longest {
        Longest {
            reply,
            note,
            arguments,
            output,
        }
    }
    [
        longest(4_000, 1_000, 300, 1_000),
        longest(4_000, 1_000, 300, 200),
        longest(4_000, 1_000, 300, 0),
        longest(2_000, 1_000, 300, 0),
        longest(1_000, 500, 200, 0),
        longest(500, 300, 100, 0),
        longest(250, 200, 100, 0),
    ]
};

/// A text and the place in the history that it's about.
type Piece = (usize, String);

fn size(pieces: &[Piece]) -> u64 {
    let sizes = pieces.iter().map(|(_, text)| text_tokens(text.len()) + 1);
    sizes.sum()
}

/// Has at most about as many tokens as there's `room`. `summary` is the place of the one that stands
/// for everything before this stretch, and `against` has the results of calls that the user didn't
/// allow.
pub(super) fn retell(
    history: &[Arc<Message>],
    against: &[Arc<Message>],
    summary: Option<usize>,
    room: u64,
) -> String {
    let mut told = Vec::new();
    if let Some(at) = summary
        && let Some(Message::User(note)) = history.get(at).map(|message| &**message)
    {
        // Half of the room is more than enough for one. That's in bytes.
        let longest = usize::try_from(room.saturating_mul(7) / 6).unwrap_or(usize::MAX);
        let text = shorten(&texts(&note.parts), longest);
        told.push((at, words::told_note(&text)));
    }
    let left = room.saturating_sub(size(&told));
    let least = LONGEST
        .last()
        .map_or(0, |longest| size(&tell(history, summary, longest)));
    let said = Said::in_history(history, against, |_| words::TOLD_IMAGE.into());
    let said = said.fit(left.saturating_sub(least.min(left / 2)));

    let mut left = left.saturating_sub(said.tokens());
    let mut rest = Vec::new();
    for longest in &LONGEST {
        rest = tell(history, summary, longest);
        if size(&rest) <= left {
            break;
        }
    }
    let newest = rest.iter().rev().take_while(|piece| {
        let is_fine = size(std::slice::from_ref(piece)) <= left;
        left = left.saturating_sub(size(std::slice::from_ref(piece)));
        is_fine
    });
    let missing = rest.len() - newest.count();
    let start = match missing {
        0 => 0,
        _ => rest.get(missing).map_or(usize::MAX, |(at, _)| *at),
    };
    told.extend(tell_said(said, start));
    if missing > 0 {
        told.push((start, words::TOLD_GAP.to_owned()));
    }
    told.extend(rest.drain(missing..));
    // Those with the same place stay in this order.
    told.sort_by_key(|(at, _)| *at);
    let texts: Vec<String> = told.into_iter().map(|(_, text)| text).collect();
    texts.join("\n\n")
}

/// `start` is where everything else starts. What has to be known about the user's words, but was
/// before that, is told here.
fn tell_said(said: Said, start: usize) -> Vec<Piece> {
    let mut told = Vec::new();
    let (statements, after_gap) = said.into_statements();
    for statement in statements {
        let Statement {
            at,
            message,
            question,
            stopped,
        } = statement;
        if after_gap == Some(at) {
            told.push((at, words::PROMPTS_MISSING.to_owned()));
        }
        if let Some((_, question)) = question.filter(|(at, _)| *at < start) {
            told.push((at, words::told_note(&words::asked(&question))));
        }
        told.push((at, words::told_prompt(&texts(&message.parts))));
        if stopped.is_some_and(|at| at < start) {
            told.push((at, words::told_note(words::STOPPED)));
        }
    }
    told
}

/// Everything except for the summary and what the user has said.
fn tell(history: &[Arc<Message>], summary: Option<usize>, longest: &Longest) -> Vec<Piece> {
    let tell = |(at, message): (usize, &Arc<Message>)| {
        let text = match &**message {
            Message::User(note) => {
                if note.author == Author::User || summary == Some(at) || is_gap(note) {
                    return None;
                }
                words::told_note(&shorten(&texts(&note.parts), longest.note))
            }
            Message::Assistant(reply) => {
                let results = history[at + 1..].iter().map_while(|it| match &**it {
                    Message::ToolResult(result) => Some(result),
                    _ => None,
                });
                step(reply, results, longest)
            }
            // It's told with its call.
            Message::ToolResult(_) => return None,
        };
        Some((at, text))
    };
    history.iter().enumerate().filter_map(tell).collect()
}

/// A reply and what came of its calls. The results have the same order, and nothing else says which
/// is which, because some servers give all calls the same ID.
fn step<'a>(
    reply: &AssistantMessage,
    mut results: impl Iterator<Item = &'a ToolResult>,
    longest: &Longest,
) -> String {
    let said = reply.parts.iter().filter_map(|part| match part {
        AssistantPart::Text(text) if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    });
    let said = said.collect::<Vec<_>>().join("\n\n");
    let mut lines = Vec::new();
    if !said.is_empty() {
        lines.push(words::told_reply(&shorten(&said, longest.reply)));
    }
    lines.extend(tool_calls(reply).map(|call| {
        let result = results.next();
        let output = match result {
            Some(result) if longest.output > 0 => {
                shorten(texts(&result.parts).trim(), longest.output)
            }
            _ => String::new(),
        };
        let arguments = shorten(&call.arguments, longest.arguments);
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
