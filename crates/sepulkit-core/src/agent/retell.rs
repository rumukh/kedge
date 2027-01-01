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
//!
//! If even the user's words are too much for one request, it takes several. Each one tells the next part, and
//! begins with the summary of everything before that.

use std::{ops::Range, sync::Arc};

use super::{
    context::{shorten, text_tokens},
    said::{Item, Said, Sayings, Statement},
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

/// A conversation, and what has to be known about it.
#[derive(Clone, Copy)]
pub(super) struct Story<'a> {
    pub history: &'a [Arc<Message>],
    /// The results of the calls that the user didn't allow.
    pub against: &'a [Arc<Message>],
    pub sayings: &'a Sayings,
    /// The place of the summary that stands for everything before this stretch.
    pub summary: Option<usize>,
    /// What was told before, if that was only the beginning.
    pub told: Option<Beginning<'a>>,
}

/// How a conversation began, in the words of whoever has written a summary of that.
#[derive(Clone, Copy)]
pub(super) struct Beginning<'a> {
    pub summary: &'a str,
    /// It's about everything before this place in the history.
    pub until: usize,
    /// How many requests it took.
    pub requests: u32,
}

/// What somebody is told who should write a summary.
pub(super) struct Told {
    pub text: String,
    /// The place in the history where it goes on with the next request. `None` if this is everything.
    pub until: Option<usize>,
}

/// So many requests are fine if the user's prompts are as long in there as they should be.
const A_FEW: u32 = 4;
/// Nobody waits for more of them than this. Then prompts are missing in the last one, and a note says so.
const MOST_REQUESTS: u32 = 16;
/// The user's texts have at least so many bytes each, unless they're shorter. The first of these counts with
/// which there are only [`A_FEW`] requests.
const LEAST: [usize; 2] = [1_000, 400];

/// Has at most about as many tokens as there's `room`. Whatever the user has said is in there. If that
/// doesn't fit next to the rest, this only tells how it began.
pub(super) fn retell(story: &Story, room: u64) -> Told {
    let Story {
        history, summary, ..
    } = *story;
    let mut told = Vec::new();
    // Half of the room is more than enough for a summary. That's in bytes.
    let longest = usize::try_from(room.saturating_mul(7) / 6).unwrap_or(usize::MAX);
    let start = story.told.map_or(0, |told| told.until);
    if let Some(before) = story.told {
        let text = shorten(before.summary, longest);
        told.push((start, words::told_summary(&text)));
    } else if let Some(at) = summary
        && let Some(Message::User(note)) = history.get(at).map(|message| &**message)
    {
        told.push((at, words::told_note(&shorten(&texts(&note.parts), longest))));
    }
    let left = room.saturating_sub(size(&told));
    let until = how_far(story, start, left);
    let places = start..until.unwrap_or(history.len());
    let least = LONGEST
        .last()
        .map_or(0, |longest| size(&tell(story, places.clone(), longest)));
    let said = story.said(places.clone());
    let said = said.fit(left.saturating_sub(least.min(left / 2)));

    let mut left = left.saturating_sub(said.tokens());
    let mut rest = Vec::new();
    for longest in &LONGEST {
        rest = tell(story, places.clone(), longest);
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
        0 => start,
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
    Told {
        text: texts.join("\n\n"),
        until,
    }
}

impl Story<'_> {
    /// What the user has said in this part of it.
    fn said(&self, places: Range<usize>) -> Said {
        let said = Said::in_history(self.history, self.against, self.sayings, words::told);
        said.only(places).without_commands()
    }
}

/// Up to which place the user's words fit from `start` on, if each step only gets one line. `None` if that's
/// all of them.
fn how_far(story: &Story, start: usize, left: u64) -> Option<usize> {
    let requests = story.told.map_or(0, |told| told.requests) + 1;
    if requests >= MOST_REQUESTS {
        return None;
    }
    let places = start..story.history.len();
    let least = LONGEST.last()?;
    let steps = tell(story, places.clone(), least).into_iter();
    let steps = steps.map(|piece| (piece.0, 0, size(std::slice::from_ref(&piece))));
    let steps: Vec<(usize, u64, u64)> = steps.collect();
    let said = story.said(places);
    let mut until = None;
    for longest in LEAST {
        let said = said.sizes(longest).map(|(at, size)| (at, size, 0));
        let mut all: Vec<_> = said.chain(steps.iter().copied()).collect();
        all.sort_by_key(|(at, ..)| *at);
        // Where each of the next requests would begin.
        let mut begins = Vec::new();
        let (mut said, mut done) = (0, 0);
        for (at, more_said, more_done) in all {
            let is_empty = said + done == 0;
            (said, done) = (said + more_said, done + more_done);
            if !is_empty && said + done.min(left / 2) > left {
                begins.push(at);
                (said, done) = (more_said, more_done);
            }
        }
        until = begins.first().copied();
        if begins.len() < A_FEW as usize {
            break;
        }
    }
    until
}

/// `start` is where everything else starts. What has to be known about the user's words, but was
/// before that, is told here.
fn tell_said(said: Said, start: usize) -> Vec<Piece> {
    let mut told = Vec::new();
    for item in said.into_items() {
        let Statement {
            at,
            message,
            question,
            stopped,
            ..
        } = match item {
            Item::Said(statement) => statement,
            Item::Missing(gap) => {
                let note = format!("[{}]", words::told_missing(gap.what.as_ref()));
                told.push((gap.at, note));
                continue;
            }
        };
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

/// Everything in this part of it, except for the summary and what the user has said.
fn tell(story: &Story, places: Range<usize>, longest: &Longest) -> Vec<Piece> {
    let Story {
        history, summary, ..
    } = *story;
    let tell = |(at, message): (usize, &Arc<Message>)| {
        let text = match &**message {
            Message::User(note) => {
                let is_said = note.author == Author::User || story.sayings.is_gap(message);
                if is_said || summary == Some(at) {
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
    let messages = history.iter().enumerate();
    let messages = messages.take(places.end).skip(places.start);
    messages.filter_map(tell).collect()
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
        Part::Text(text) => text.clone(),
        other => words::told(other).unwrap_or_default(),
    });
    texts.collect::<Vec<_>>().join("\n")
}
