//! What a model gets: how large it is, and what goes out when it gets too large.
//!
//! Within a stretch, requests only grow. When one would get too large, a fresh stretch starts in
//! one go: old bulky tool output is cleared, and if that isn't enough, the model writes a summary
//! of the older part. The shares follow <https://arxiv.org/abs/2609.20804>.

use std::sync::Arc;

use super::{
    ContextUse, Limits, Setup,
    input::ModelChoice,
    record::{Stretch, StretchReason},
    state::State,
    words,
};
use crate::{
    message::{AssistantMessage, AssistantPart, Author, Message, Part, Usage, UserMessage},
    tool::ToolSpec,
};

/// Roughly what an image costs, in tokens.
const IMAGE: u64 = 1_600;
/// Old tool output of more bytes than this is cleared.
const BULKY: usize = 1_000;
/// Texts aren't cut to less than this many bytes.
const SHORTEST_CUT: usize = 2_000;
/// If the server has rejected the input as too long this often, everything old goes out without a
/// summary, and so do all images.
const DESPERATE: u32 = 3;

/// What to do before the next request.
pub(super) enum Plan {
    /// Nothing. It fits.
    Ask,
    Start(Box<Stretch>),
    /// Get a summary with this history, then call [`summarised`].
    Summarise(Vec<Arc<Message>>),
}

pub(super) fn plan(state: &State, setup: &Setup) -> Plan {
    let start = |why, material| {
        let stretch = stretch(state, setup, why, material, None);
        Plan::Start(Box::new(stretch))
    };
    let trouble = &state.carried.trouble;
    let Some(head) = &state.stretch else {
        return start(StretchReason::First, accepted(state));
    };
    if trouble.repair {
        let mut material = accepted(state);
        if state.refused.is_none() {
            material.history = plain(&material.history);
        }
        return start(StretchReason::Repair, material);
    }
    // A stretch that has just started is as small as it gets, unless the server disagrees.
    let has_grown = state.history.len() > head.messages;
    let is_full = has_grown && used(state, setup) > limit(state, setup);
    if is_full || trouble.too_long > head.too_long {
        return shrink(state, setup);
    }
    // The stretch of an adopted conversation has nothing but its history.
    let is_adopted = head.system.is_empty() && !setup.system.is_empty();
    if is_adopted || head.tools != setup.tools {
        return start(StretchReason::NewTools, accepted(state));
    }
    Plan::Ask
}

/// Everything that's there, but with the current system prompt. The tools start over.
pub(super) fn renewed(state: &State, setup: &Setup) -> Stretch {
    let material = accepted(state);
    let mut stretch = stretch(state, setup, StretchReason::NewTools, material, None);
    stretch.carried.tool_states.clear();
    stretch
}

/// What a fresh stretch is made of.
struct Material {
    history: Vec<Arc<Message>>,
    /// See [`Stretch::summary_at`].
    summary: Option<usize>,
    /// How many outputs and images were cleared.
    cleared: u32,
}

/// The history without what a model has refused. A fresh stretch never has it, because the model
/// could refuse everything else, too.
fn accepted(state: &State) -> Material {
    let history = &state.history;
    let summary = state.stretch.as_ref().and_then(|head| head.summary);
    let Some(refused) = &state.refused else {
        return Material {
            history: history.clone(),
            summary,
            cleared: 0,
        };
    };
    let mut kept = history[..refused.messages.start].to_vec();
    // The last calls are still there and need results.
    let results = history[refused.messages.clone()].iter();
    kept.extend(results.map_while(|message| match &**message {
        Message::ToolResult(result) => {
            let mut result = result.clone();
            result.parts = vec![Part::Text(words::OUTPUT_REFUSED.into())];
            Some(Arc::new(Message::ToolResult(result)))
        }
        _ => None,
    }));
    let cleared = (kept.len() - refused.messages.start) as u32;
    kept.push(Arc::new(Message::User(words::note(words::REFUSED))));
    // What the model said to it, and the results of calls that never ran.
    let is_answer = |message: &&Arc<Message>| !matches!(&***message, Message::User(_));
    let rest = history[refused.messages.end..].iter();
    kept.extend(rest.skip_while(is_answer).cloned());
    Material {
        history: kept,
        summary: summary.filter(|at| *at < refused.messages.start),
        cleared,
    }
}

fn shrink(state: &State, setup: &Setup) -> Plan {
    let sizes = Sizes::new(state, setup);
    if state.carried.trouble.too_long >= DESPERATE {
        return Plan::Start(Box::new(summarised(state, setup, None, None)));
    }
    let mut material = accepted(state);
    let history = &material.history;
    let (old, recent) = history.split_at(sizes.recent(history));
    let (cleared, count) = clear(old);
    let old_size = tokens(&cleared);
    let is_enough = sizes.fixed + old_size + tokens(recent) <= sizes.target;
    // Without anything old, a summary would only repeat what's there anyway.
    if !is_enough && old_size > sizes.limit / 20 {
        return Plan::Summarise(to_summarise(state, &sizes, cleared));
    }
    // Every message is still in its place, and so is an older summary.
    material.history = cut([&cleared, recent].concat(), sizes.room());
    material.cleared += count;
    let stretch = stretch(state, setup, StretchReason::Full, material, None);
    Plan::Start(Box::new(stretch))
}

/// The stretch that starts with a summary. `None` if the model didn't write one. Then an older one
/// is better than nothing.
pub(super) fn summarised(
    state: &State,
    setup: &Setup,
    summary: Option<&str>,
    usage: Option<Usage>,
) -> Stretch {
    let sizes = Sizes::new(state, setup);
    let mut material = accepted(state);
    let before = material.summary.map(|at| material.history.remove(at));
    let (old, recent) = material.history.split_at(sizes.recent(&material.history));

    let mut history = prompts(old, sizes.limit / 10);
    material.summary = Some(history.len());
    history.push(match (summary, before) {
        (None, Some(before)) => without_the_rest(before),
        _ => {
            let text = words::summary(summary.unwrap_or(words::NO_SUMMARY));
            Arc::new(Message::User(words::note(text)))
        }
    });
    if state.carried.trouble.too_long < DESPERATE {
        history.extend_from_slice(recent);
    } else {
        let without = |message| without_images(message, words::IMAGE_CLEARED);
        history.extend(recent.iter().map(without));
    }
    material.history = cut(history, sizes.room());
    stretch(state, setup, StretchReason::Full, material, usage)
}

/// Says in a summary that nothing is known about what came after it.
fn without_the_rest(mut summary: Arc<Message>) -> Arc<Message> {
    let note = Part::Text(words::NOTHING_SINCE.into());
    if let Message::User(UserMessage { parts, .. }) = Arc::make_mut(&mut summary)
        && !parts.contains(&note)
    {
        parts.push(note);
    }
    summary
}

fn stretch(
    state: &State,
    setup: &Setup,
    why: StretchReason,
    material: Material,
    summary: Option<Usage>,
) -> Stretch {
    let mut carried = state.carried.clone();
    carried.trouble.repair = false;
    carried.since = state.unseen_since();
    Stretch {
        why,
        system: setup.system.clone(),
        tools: setup.tools.clone(),
        history: material.history,
        cleared: material.cleared,
        summary,
        summary_at: material.summary,
        carried,
    }
}

/// All of them in our own estimate, so that they can be compared with [`tokens`].
struct Sizes {
    limit: u64,
    /// A fresh stretch should be this small, so that the next one isn't needed soon.
    target: u64,
    /// The system prompt and the tools.
    fixed: u64,
    /// The least number of recent steps to keep, even if they're large.
    steps: usize,
}

impl Sizes {
    fn new(state: &State, setup: &Setup) -> Self {
        let limit = (limit(state, setup) as f64 / error_of_estimate(state)) as u64;
        Self {
            limit,
            target: limit / 10 * 6,
            fixed: fixed(&setup.system, &setup.tools),
            // At the end not even one, so that no single step can block a session for good.
            steps: match state.carried.trouble.too_long {
                0 | 1 => 2,
                2 | 3 => 1,
                _ => 0,
            },
        }
    }

    fn room(&self) -> u64 {
        self.target.saturating_sub(self.fixed)
    }

    /// Where the part starts that stays unchanged.
    fn recent(&self, history: &[Arc<Message>]) -> usize {
        let budget = self.limit / 10 * 3;
        let (mut start, mut size, mut steps) = (history.len(), 0, 0);
        for (index, message) in history.iter().enumerate().rev() {
            size += message_tokens(message);
            // The model hasn't seen these yet, so they have to stay in any case.
            let is_new = steps == 0 && matches!(&**message, Message::User(_));
            if size > budget && steps >= self.steps && !is_new {
                break;
            }
            match &**message {
                // Never without the reply it belongs to.
                Message::ToolResult(_) => {}
                Message::User(_) => start = index,
                Message::Assistant(_) => {
                    start = index;
                    steps += 1;
                }
            }
        }
        start
    }
}

/// How many tokens the server has counted for each one we have estimated.
///
/// Without this, a fresh stretch could still be too large by the server's count. Then every step
/// would start another one.
fn error_of_estimate(state: &State) -> f64 {
    let (Some(measured), Some(head)) = (state.measured, &state.stretch) else {
        return 1.0;
    };
    let sent = &state.history[..measured.sent];
    let estimate = fixed(&head.system, &head.tools) + tokens(sent);
    (measured.input as f64 / estimate.max(1) as f64).clamp(0.3, 8.0)
}

/// The most tokens the next request may have.
pub(super) fn limit(state: &State, setup: &Setup) -> u64 {
    let halvings = state.carried.trouble.too_long.min(16);
    (model_limit(&state.carried.model, &setup.limits) >> halvings).max(1)
}

/// The most tokens a request to this model may have if nothing goes wrong.
pub(super) fn model_limit(model: &ModelChoice, limits: &Limits) -> u64 {
    // Some room is for the request for a summary, and for mistakes in the estimate.
    let usable = match model.max_input_tokens {
        0 => u64::MAX,
        max => max - max / 20,
    };
    limits.context.min(usable)
}

/// How many tokens the next request has. The part that the server has already counted is exact.
pub(super) fn used(state: &State, setup: &Setup) -> u64 {
    match state.measured {
        Some(measured) => measured.tokens + tokens(&state.history[measured.messages..]),
        None => {
            let fixed = match &state.stretch {
                Some(head) => fixed(&head.system, &head.tools),
                None => fixed(&setup.system, &setup.tools),
            };
            fixed + tokens(&state.history)
        }
    }
}

pub(super) fn context_use(state: &State, setup: &Setup) -> ContextUse {
    ContextUse {
        used: used(state, setup),
        limit: limit(state, setup),
    }
}

fn fixed(system: &str, tools: &[ToolSpec]) -> u64 {
    let tools: usize = tools
        .iter()
        .map(|tool| tool.description.len() + tool.parameters.to_string().len())
        .sum();
    text_tokens(system.len() + tools)
}

pub(super) fn tokens(history: &[Arc<Message>]) -> u64 {
    history.iter().map(|message| message_tokens(message)).sum()
}

pub(super) fn message_tokens(message: &Message) -> u64 {
    let size = match message {
        Message::User(message) => parts_tokens(&message.parts),
        Message::ToolResult(result) => parts_tokens(&result.parts),
        Message::Assistant(reply) => {
            let written = reply.parts.iter().map(|part| match part {
                AssistantPart::Text(text) => text.len(),
                AssistantPart::ToolCall(call) => call.name.len() + call.arguments.len(),
                AssistantPart::Thinking(_) => 0,
            });
            // The original form also has the thinking, encrypted and so longer than it counts.
            let native = reply.native.as_ref().map_or(0, |it| it.body.get().len());
            text_tokens(written.sum()).max(native as u64 / 5)
        }
    };
    size + 8
}

fn parts_tokens(parts: &[Part]) -> u64 {
    parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => text_tokens(text.len()),
            Part::Image { .. } => IMAGE,
        })
        .sum()
}

/// A token is about 3.5 bytes of code or English.
fn text_tokens(bytes: usize) -> u64 {
    bytes as u64 * 2 / 7
}

fn text_size(parts: &[Part]) -> (usize, usize) {
    parts
        .iter()
        .fold((0, 0), |(bytes, images), part| match part {
            Part::Text(text) => (bytes + text.len(), images),
            Part::Image { .. } => (bytes, images + 1),
        })
}

/// Clears bulky tool output.
fn clear(history: &[Arc<Message>]) -> (Vec<Arc<Message>>, u32) {
    let mut count = 0;
    let history = history
        .iter()
        .map(|message| {
            let Message::ToolResult(result) = &**message else {
                return message.clone();
            };
            let (bytes, images) = text_size(&result.parts);
            if bytes <= BULKY && images == 0 {
                return message.clone();
            }
            count += 1;
            let mut result = result.clone();
            result.parts = vec![Part::Text(words::output_cleared(bytes, images))];
            Arc::new(Message::ToolResult(result))
        })
        .collect();
    (history, count)
}

/// What the model gets to write a summary of it.
fn to_summarise(state: &State, sizes: &Sizes, cleared: Vec<Arc<Message>>) -> Vec<Arc<Message>> {
    let max = state.carried.model.max_input_tokens;
    // The last request is still in the server's cache, so repeating it costs little.
    let last_request = state
        .measured
        .filter(|measured| max == 0 || measured.tokens < max - max / 20)
        .filter(|_| state.carried.trouble.too_long == 0 && state.refused.is_none())
        .map(|measured| state.history[..measured.sent].to_vec());
    let mut history = last_request.unwrap_or_else(|| cut(cleared, sizes.limit - sizes.limit / 10));
    history.push(Arc::new(Message::User(words::note(words::SUMMARISE))));
    history
}

/// The user's own words, as far as they fit. The newest ones matter most.
pub(super) fn prompts(old: &[Arc<Message>], budget: u64) -> Vec<Arc<Message>> {
    let mut left = budget;
    let mut kept = Vec::new();
    for message in old.iter().rev() {
        let Message::User(prompt) = &**message else {
            continue;
        };
        if prompt.author != Author::User {
            continue;
        }
        let prompt = Message::User(UserMessage {
            author: prompt.author,
            parts: replace_images(&prompt.parts, words::IMAGE_CLEARED),
        });
        let size = message_tokens(&prompt);
        if size > left {
            if kept.is_empty() {
                kept = cut(vec![Arc::new(prompt)], left);
            }
            break;
        }
        left -= size;
        kept.push(Arc::new(prompt));
    }
    kept.reverse();
    kept
}

/// Cuts the longest texts until everything fits, or until nothing long is left. What the model
/// has written itself stays.
pub(super) fn cut(mut history: Vec<Arc<Message>>, room: u64) -> Vec<Arc<Message>> {
    let longest = usize::try_from(room.saturating_mul(2)).unwrap_or(usize::MAX);
    // Even if there's no room at all, for example because the system prompt is huge, this helps.
    let mut longest = longest.max(SHORTEST_CUT);
    while tokens(&history) > room && longest >= SHORTEST_CUT {
        for message in &mut history {
            let parts = match &**message {
                Message::User(message) => &message.parts,
                Message::ToolResult(result) => &result.parts,
                Message::Assistant(_) => continue,
            };
            let too_long = |part: &Part| matches!(part, Part::Text(text) if text.len() > longest);
            if !parts.iter().any(too_long) {
                continue;
            }
            match Arc::make_mut(message) {
                Message::User(UserMessage { parts, .. }) => cut_parts(parts, longest),
                Message::ToolResult(result) => cut_parts(&mut result.parts, longest),
                Message::Assistant(_) => {}
            }
        }
        longest /= 2;
    }
    history
}

fn cut_parts(parts: &mut [Part], longest: usize) {
    for part in parts {
        let Part::Text(text) = part else { continue };
        if text.len() > longest {
            *text = shorten(text, longest);
        }
    }
}

/// Leaves out the middle of a text if it has more bytes than this.
pub(super) fn shorten(text: &str, longest: usize) -> String {
    if text.len() <= longest {
        return text.to_owned();
    }
    let start = text.floor_char_boundary(longest / 2);
    let end = text.ceil_char_boundary(text.len() - longest / 2);
    let note = words::left_out(end - start);
    format!("{}{note}{}", &text[..start], &text[end..])
}

/// Without everything that a server could reject: images, and replies in their original form.
fn plain(history: &[Arc<Message>]) -> Vec<Arc<Message>> {
    history
        .iter()
        .map(|message| match &**message {
            Message::Assistant(reply) if reply.native.is_some() => {
                Arc::new(Message::Assistant(AssistantMessage {
                    native: None,
                    ..reply.clone()
                }))
            }
            _ => without_images(message, words::IMAGE_CLEARED),
        })
        .collect()
}

/// The history as this model can read it.
pub(super) fn readable(history: &[Arc<Message>], accepts_images: bool) -> Vec<Arc<Message>> {
    if accepts_images {
        return history.to_vec();
    }
    history
        .iter()
        .map(|message| without_images(message, words::NO_IMAGES))
        .collect()
}

fn without_images(message: &Arc<Message>, instead: &str) -> Arc<Message> {
    let has_image = |parts: &[Part]| parts.iter().any(|part| matches!(part, Part::Image { .. }));
    match &**message {
        Message::User(message) if has_image(&message.parts) => {
            Arc::new(Message::User(UserMessage {
                author: message.author,
                parts: replace_images(&message.parts, instead),
            }))
        }
        Message::ToolResult(result) if has_image(&result.parts) => {
            let mut result = result.clone();
            result.parts = replace_images(&result.parts, instead);
            Arc::new(Message::ToolResult(result))
        }
        _ => message.clone(),
    }
}

fn replace_images(parts: &[Part], instead: &str) -> Vec<Part> {
    parts
        .iter()
        .map(|part| match part {
            Part::Image { .. } => Part::Text(instead.to_owned()),
            Part::Text(_) => part.clone(),
        })
        .collect()
}
