//! What a model gets: how large it is, and what goes out when it gets too large.
//!
//! Within a stretch, requests only grow, so the server finds nearly all of each one in its cache.
//! When one would get [too large](ModelChoice::context_limit), a fresh stretch starts in one go: old
//! bulky tool output is cleared, and old thinking, too. If that isn't enough, the model writes a
//! summary of the older part. The shares follow <https://arxiv.org/abs/2609.20804>.
//!
//! A fresh stretch is the expensive moment, because nothing of it is in the cache. So it comes as
//! late as the model allows, and then it's [small](LARGEST_WHOLE). But after a [long
//! break](is_after_break), nothing is in the cache anyway, so that's a good moment for one. Then it
//! comes [earlier](Limits::after_break).
//!
//! A request can also have too many [bytes](super::bytes), mostly because of images. Then only those go
//! out, and no summary is needed.
//!
//! # How much is a token?
//!
//! For the same code, Claude Opus 5.6 counts a token for every 2.3 bytes, and GPT-6 for every 3.6.
//! So our own estimate is what Claude would count. It's only for what no server has counted yet, and
//! it's corrected by [what they have counted before](ratio).

use std::{
    ops::{AddAssign, Range},
    sync::Arc,
    time::Duration,
};

use super::{
    ContextUse, Limits, Setup, Trust, bytes,
    input::ModelChoice,
    record::{Stretch, StretchReason},
    retell::{Beginning, Story, Told, retell},
    said::{Said, Sayings, is_among, is_prompt, keep_question},
    state::{Counted, Measured, State, lose_originals, made_way},
    words::{self, Older},
};
use crate::{
    blob::SizeOf,
    id::ExecutionId,
    message::{AssistantMessage, AssistantPart, Message, Part, Usage, UserMessage},
    model::Expected,
    time::Timestamp,
    tool::ToolSpec,
};

/// If nobody knows how much a model takes, a request may have this many tokens.
const UNKNOWN: u64 = 200_000;
/// The shares of a fresh stretch are of at most this many tokens, however much the model takes.
/// Everything in there costs the full price once more, or even twice that for the cache, and every
/// step after it reads it again.
pub(super) const LARGEST_WHOLE: u64 = 400_000;
/// How long the server keeps a conversation in its cache if nobody knows, in minutes. A shorter break
/// than this is never a long one, even if the cache is gone, because people take those all the time.
const HOUR: u32 = 60;
/// Roughly what an image costs, in tokens.
const IMAGE: u64 = 1_600;
/// The same for a second of a recording. That's what OpenAI takes.
const SECOND: u64 = 20;
/// Old tool output of more bytes than this is cleared.
const BULKY: usize = 1_000;
/// Texts aren't cut to less than this many bytes.
const SHORTEST_CUT: usize = 2_000;
/// How many digits of a call's ID name it, if that's enough to tell it apart.
const SHORTEST_END: usize = 6;
/// If the server has rejected the input as too long this often, everything old goes out without a
/// summary, and so do all images.
const DESPERATE: u32 = 3;

impl ModelChoice {
    /// The most tokens a request may have before a fresh stretch starts.
    ///
    /// That's 80% of what the model takes. The rest is for what a single step can add, for mistakes
    /// in the estimate and for the request for a summary. If long requests cost more, it's 90% of
    /// what the model takes at the [normal price](Self::price_step), unless the user wants a
    /// [long context](Self::long_context).
    pub fn context_limit(&self) -> u64 {
        self.limit(self.long_context == Some(true))
    }

    /// Whether it makes a difference if the user wants a [long context](Self::long_context).
    pub fn has_long_context(&self) -> bool {
        self.limit(true) > self.limit(false)
    }

    fn limit(&self, may_cost_more: bool) -> u64 {
        let limit = match self.max_input_tokens {
            0 => UNKNOWN,
            max => max / 10 * 8,
        };
        match self.price_step {
            Some(step) if !may_cost_more => limit.min(step / 10 * 9),
            _ => limit,
        }
    }

    /// The most tokens of a single request. With more, the model doesn't take it, or it costs more
    /// than the user wants.
    fn most(&self) -> u64 {
        let max = match self.max_input_tokens {
            0 => u64::MAX,
            max => max,
        };
        let most = match self.price_step {
            Some(step) if self.long_context != Some(true) => max.min(step),
            _ => max,
        };
        most - most / 20
    }

    /// Whether the last request can be sent once more, with a little at its end. Then most of it
    /// comes from the server's cache.
    fn can_repeat(&self, last: &Measured) -> bool {
        const LITTLE: u64 = 1_000;
        last.model == self.model && last.input + LITTLE <= self.most()
    }
}

/// What to do before the next request.
pub(super) enum Plan {
    /// Nothing. It fits.
    Ask,
    Start(Box<Stretch>),
    /// Get a summary with this history, then call [`summarised`]. If there's a place, it's only about what comes
    /// before that. Then make a [`Telling`] of it, and ask once more.
    Summarise(Vec<Arc<Message>>, Option<usize>),
}

/// A summary of how a conversation began. Whoever writes it couldn't be told everything at once.
#[derive(Clone, Debug)]
pub(super) struct Telling {
    pub history: Whole,
    /// It's about everything before this place in there.
    pub until: usize,
    pub summary: String,
    /// How many there were for it so far.
    pub requests: u32,
}

/// A history in which a place always means the same, although more can come at its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Whole {
    /// When its stretch has started.
    began: Option<Timestamp>,
    /// What isn't in there, because the model that gets it has refused that. See [`accepted`].
    refused: Option<Range<usize>>,
}

impl Whole {
    pub fn of(state: &State, model: &str) -> Self {
        let refused = state.refused_by(model);
        Self {
            began: state.stretch.as_ref().map(|head| head.began),
            refused: refused.map(|refused| refused.messages.clone()),
        }
    }
}

/// What somebody has written about the older part of a conversation.
#[derive(Clone, Copy)]
pub(super) enum Written<'a> {
    Nothing,
    All(&'a str),
    /// Only about the beginning of it.
    Some(&'a str),
}

/// `trust` is what the user trusted when the current stretch started, and `telling` is what somebody has written by
/// now who can't be told everything at once.
pub(super) fn plan(
    state: &State,
    setup: &Setup,
    trust: &Trust,
    size_of: &SizeOf,
    telling: Option<&Telling>,
    now: Timestamp,
) -> Plan {
    let start = |why, material| {
        let stretch = stretch(state, setup, size_of, why, material, None);
        Plan::Start(Box::new(stretch))
    };
    let trouble = &state.carried.trouble;
    let Some(head) = &state.stretch else {
        return start(StretchReason::First, accepted(state));
    };
    if trouble.repair {
        let mut material = accepted(state);
        if state.refused().is_none() {
            material.change(|history| *history = plain(history));
        }
        return start(StretchReason::Repair, material);
    }
    // If it was made for this model, it's small enough, or it can't get any smaller. Unless the
    // server disagrees, of course, or there was a long break since then.
    let had_break = is_after_break(state, now) && !is_after_break(state, head.began);
    let is_fine = !had_break
        && state.history.len() == head.messages
        && head.made_for.as_ref() == Some(&state.carried.model);
    let is_full = !is_fine && used(state, setup) > limit_at(state, setup, now);
    if is_full || trouble.too_long > head.too_long {
        let history = Whole::of(state, &state.carried.model.model);
        let telling = telling.filter(|telling| telling.history == history);
        return shrink(state, setup, size_of, telling, now);
    }
    if bytes::are_too_many(state, size_of) {
        return start(StretchReason::Full, compact(state));
    }
    // The stretch of an adopted conversation has nothing but its history.
    let is_adopted = head.system.is_empty() && !setup.system.is_empty();
    if is_adopted || !still_true(&head.tools, setup) {
        return start(StretchReason::NewTools, accepted(state));
    }
    if has_changed(trust, &setup.trust) && head.system != setup.system {
        return start(StretchReason::NewTrust, accepted(state));
    }
    Plan::Ask
}

/// Whether these are the tools, and everything that the model has heard about them still holds.
fn still_true(known: &[ToolSpec], setup: &Setup) -> bool {
    let same = |(known, now): (&ToolSpec, &ToolSpec)| {
        known == now || known.name == now.name && setup.earlier.contains(known)
    };
    known.len() == setup.tools.len() && known.iter().zip(&*setup.tools).all(same)
}

/// Whether the user has changed their mind about a folder. One that's only in one of the two says
/// nothing about that. There may just be a new link in the project.
fn has_changed(before: &Trust, now: &Trust) -> bool {
    let is_new = |(folder, was_trusted): (&String, &bool)| {
        let is_trusted = now.get(folder);
        is_trusted.is_some_and(|is_trusted| is_trusted != was_trusted)
    };
    before.iter().any(is_new)
}

/// Everything that's there, but with the current system prompt. The tools start over.
pub(super) fn renewed(state: &State, setup: &Setup, size_of: &SizeOf) -> Stretch {
    let (why, material) = (StretchReason::NewTools, accepted(state));
    let mut stretch = stretch(state, setup, size_of, why, material, None);
    stretch.carried.tool_states.clear();
    stretch
}

/// What a fresh stretch is made of.
struct Material {
    history: Vec<Arc<Message>>,
    /// See [`State::against`]. These are the messages themselves, because their places change.
    against: Vec<Arc<Message>>,
    /// See [`State::sayings`].
    sayings: Sayings,
    /// See [`Stretch::summary_at`].
    summary: Option<usize>,
    /// How many outputs were cleared, and what went out with them or alone.
    cleared: u32,
    others: Others,
}

impl Material {
    /// See [`State::against`].
    fn places_against(&self) -> Vec<usize> {
        let messages = self.history.iter().enumerate();
        let messages = messages.filter(|(_, message)| is_among(message, &self.against));
        messages.map(|(place, _)| place).collect()
    }

    /// The newest models only get to see a thought if nothing before it has changed. But if a reply had to
    /// make way and no model has gone on from there yet, that may be all there is of it. So this says in
    /// words what it was.
    fn tell_last_thoughts(&mut self, state: &State) {
        lose_originals(&mut self.history);
        // They're in there only once, because whoever says it takes out the originals.
        let thoughts = words::last_thoughts(made_way(&state.history).map(|(_, reply)| reply));
        let note = thoughts.map(|it| Arc::new(Message::User(it)));
        self.history.extend(note);
    }

    /// See [`cut`].
    fn cut(&mut self, room: u64) {
        let sayings = self.sayings.clone();
        self.change(|history| *history = cut(std::mem::take(history), &sayings, room));
    }

    /// Changes messages, but none of their places.
    fn change<T>(&mut self, change: impl FnOnce(&mut Vec<Arc<Message>>) -> T) -> T {
        let places = self.places_against();
        let sayings = self.sayings.in_history(&self.history);
        let result = change(&mut self.history);
        let against = places.into_iter().map(|place| self.history[place].clone());
        self.against = against.collect();
        self.sayings = Sayings::new(&self.history, &sayings);
        result
    }
}

/// The history without what the model has refused. A fresh stretch never has it, because the model
/// could refuse everything else, too.
fn accepted(state: &State) -> Material {
    let history = &state.history;
    let summary = state.stretch.as_ref().and_then(|head| head.summary);
    let against = state.against.iter().filter_map(|place| history.get(*place));
    let against = against.cloned().collect();
    let sayings = Sayings::new(history, &state.sayings);
    let Some(refused) = state.refused() else {
        return Material {
            history: history.clone(),
            against,
            sayings,
            summary,
            cleared: 0,
            others: Others::default(),
        };
    };
    let mut kept = history[..refused.messages.start].to_vec();
    let removed = history[refused.messages.clone()].iter();
    // The last calls are still there and need results.
    let results = removed.clone();
    let (mut cleared, mut others) = (0, Others::default());
    kept.extend(results.map_while(|message| match &**message {
        Message::ToolResult(result) => {
            let left = words::without_output(&result.parts);
            cleared += u32::from(left == words::OUTPUT_REFUSED);
            others += text_size(&result.parts).1;
            let mut result = result.clone();
            result.parts = vec![Part::Text(left.into())];
            Some(Arc::new(Message::ToolResult(result)))
        }
        _ => None,
    }));
    kept.push(Arc::new(Message::User(words::note(words::REFUSED))));
    // This belongs to the reply before it, which stays.
    let is_thought = |message: &&Arc<Message>| matches!(&***message, Message::User(it) if words::is_last_thoughts(it));
    kept.extend(removed.filter(is_thought).cloned());
    // What the model said to it, and the results of calls that never ran.
    let is_answer = |message: &&Arc<Message>| !matches!(&***message, Message::User(_));
    let rest = history[refused.messages.end..].iter();
    kept.extend(rest.skip_while(is_answer).cloned());
    Material {
        history: kept,
        against,
        sayings,
        summary: summary.filter(|at| *at < refused.messages.start),
        cleared,
        others,
    }
}

/// The same for a stretch that has to be small. No other model has much use for the original form of
/// a reply, which mostly consists of encrypted thinking.
fn compact(state: &State) -> Material {
    let mut material = accepted(state);
    let model = &state.carried.model.model;
    for message in &mut material.history {
        if let Message::Assistant(reply) = &**message
            && reply.model != *model
        {
            *message = without_original(message);
        }
    }
    material
}

fn shrink(
    state: &State,
    setup: &Setup,
    size_of: &SizeOf,
    telling: Option<&Telling>,
    now: Timestamp,
) -> Plan {
    let sizes = Sizes::new(state, setup);
    if state.carried.trouble.too_long >= DESPERATE {
        let (written, usage) = match telling {
            // What it has used is already saved.
            Some(telling) => (Written::Some(&telling.summary), Some(Usage::default())),
            None => (Written::Nothing, None),
        };
        let stretch = summarised(state, setup, size_of, now, written, usage);
        return Plan::Start(Box::new(stretch));
    }
    let mut material = compact(state);
    let history = &material.history;
    let (old, recent) = history.split_at(sizes.recent(history));
    let (cleared, count, others) = clear(old, &material.against, &Ends::of_calls(history));
    let old_size = tokens(&cleared);
    let is_enough = sizes.fixed + old_size + tokens(recent) <= sizes.target();
    // Without anything old, a summary would only repeat what's there anyway.
    if !is_enough && old_size > sizes.whole / 20 {
        return to_summarise(state, now, &sizes, &material, telling);
    }
    // Every message is still in its place, and so is an older summary.
    material.history = [&cleared, recent].concat();
    material.cut(sizes.room());
    material.cleared += count;
    material.others += others;
    let why = full(state, setup, now);
    let stretch = stretch(state, setup, size_of, why, material, None);
    Plan::Start(Box::new(stretch))
}

/// Why it has to get smaller.
fn full(state: &State, setup: &Setup, now: Timestamp) -> StretchReason {
    let known = state.stretch.as_ref().map_or(0, |head| head.too_long);
    let is_rejected = state.carried.trouble.too_long > known;
    let max = state.carried.model.max_input_tokens;
    if is_rejected || (max > 0 && used(state, setup) > max) {
        StretchReason::TooLong
    } else if is_after_break(state, now) {
        StretchReason::Break
    } else {
        StretchReason::Full
    }
}

/// The stretch that starts with a summary. `None` if the model didn't write one. Then an older one
/// is better than nothing.
pub(super) fn summarised(
    state: &State,
    setup: &Setup,
    size_of: &SizeOf,
    now: Timestamp,
    written: Written,
    usage: Option<Usage>,
) -> Stretch {
    let sizes = Sizes::new(state, setup);
    let mut material = compact(state);
    let before = material.summary.map(|at| material.history.remove(at));
    let start = sizes.recent(&material.history);
    if state.carried.trouble.too_long >= DESPERATE {
        material.change(|history| {
            for message in &mut history[start..] {
                *message = replace(message, words::cleared);
            }
        });
    }
    let (old, recent) = material.history.split_at(start);
    let mut recent = recent.to_vec();
    keep_question(old, &mut recent);

    let said = Said::in_history(old, &material.against, &material.sayings, words::cleared);
    let has_newer = recent.iter().any(|message| is_prompt(message));
    let older = Older::new(!said.is_empty(), has_newer);
    let summary = |text: &str| {
        let text = words::summary(text, older, &state.carried.background);
        Arc::new(Message::User(words::note(text)))
    };
    let summary = match (written, before) {
        (Written::All(text), _) => summary(text),
        (Written::Some(text), _) => without_the_rest(summary(text)),
        (Written::Nothing, Some(before)) => without_the_rest(before),
        (Written::Nothing, None) => summary(words::NO_SUMMARY),
    };
    let others = message_tokens(&summary) + tokens(&recent);
    let free = sizes.room().saturating_sub(others);
    let said = said.fit_into_stretch(sizes.whole, free);
    let mut history = said.into_history(&mut material.sayings);
    material.summary = Some(history.len());
    history.push(summary);
    history.extend(recent);
    material.history = history;
    material.cut(sizes.room());
    let why = full(state, setup, now);
    stretch(state, setup, size_of, why, material, usage)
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

/// Whatever the reason is, its server has to take it.
fn stretch(
    state: &State,
    setup: &Setup,
    size_of: &SizeOf,
    why: StretchReason,
    mut material: Material,
    summary: Option<Usage>,
) -> Stretch {
    material.tell_last_thoughts(state);
    let take_out = |history: &mut Vec<_>| bytes::take_out(history, state, setup, size_of);
    let others = material.change(take_out);
    material.others += others;
    let mut carried = state.carried.clone();
    carried.trouble.repair = false;
    carried.since = state.unseen_since();
    if let StretchReason::Full | StretchReason::TooLong | StretchReason::Break = why {
        // It has just been made small, so the last break doesn't matter any more.
        carried.asked = None;
    }
    // An hour is better than a few minutes if nobody knows how many those are.
    let has_choice = carried.model.short_cache_minutes.is_some();
    let is_short = carried.is_delegated == Some(true) && has_choice;
    Stretch {
        why,
        system: setup.system.clone(),
        trust: setup.trust.clone(),
        tools: setup.tools.clone(),
        against: material.places_against(),
        sayings: material.sayings.in_history(&material.history),
        history: material.history,
        cleared: material.cleared,
        cleared_images: material.others.images,
        cleared_recordings: material.others.recordings,
        summary,
        summary_at: material.summary,
        short_cache: is_short,
        carried,
    }
}

/// All of them in our own estimate, so that they can be compared with [`tokens`].
struct Sizes {
    /// See [`ModelChoice::most`].
    most: u64,
    /// What a request for a summary may have if it only [tells](retell) what has happened.
    told: u64,
    /// What the shares are of, see [`whole`].
    whole: u64,
    /// The system prompt and the tools.
    fixed: u64,
    /// The least number of recent steps to keep, even if they're large.
    steps: usize,
}

impl Sizes {
    fn new(state: &State, setup: &Setup) -> Self {
        let model = &state.carried.model;
        let whole = limit(state, setup).min(whole(model, &setup.limits));
        let ratio = ratio(state);
        // These have to fit in any case. The ratio may be low because of something that isn't in
        // there.
        let careful = |tokens: u64| (tokens as f64 / ratio.max(1.0)) as u64;
        Self {
            most: careful(model.most()),
            told: careful(whole / 10 * 9),
            whole: (whole as f64 / ratio) as u64,
            fixed: fixed(&setup.system, &setup.tools),
            // At the end not even one, so that no single step can block a session for good.
            steps: match state.carried.trouble.too_long {
                0 | 1 => 2,
                2 | 3 => 1,
                _ => 0,
            },
        }
    }

    /// A fresh stretch should be this small, so that the next one isn't needed soon.
    fn target(&self) -> u64 {
        self.whole / 10 * 6
    }

    fn room(&self) -> u64 {
        self.target().saturating_sub(self.fixed)
    }

    /// Where the part starts that stays unchanged.
    fn recent(&self, history: &[Arc<Message>]) -> usize {
        let budget = self.whole / 10 * 3;
        // The rest is for what the user has said, and for a summary.
        let most = self.most.saturating_sub(self.fixed + self.whole / 10 * 3);
        let (mut start, mut size, mut least, mut steps) = (history.len(), 0, 0, 0);
        for (index, message) in history.iter().enumerate().rev() {
            size += message_tokens(message);
            least += least_tokens(message);
            // The model hasn't seen these yet, so they have to stay in any case.
            let is_new = steps == 0 && matches!(&**message, Message::User(_));
            // A model that takes much more may have written more than this one can read.
            let is_needed = steps < self.steps && least <= most;
            if size > budget && !is_needed && !is_new {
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

/// How many tokens the server of this model counts for each one we have estimated.
///
/// Without this, a fresh stretch could still be too large by the server's count. Then every step
/// would start another one.
fn ratio(state: &State) -> f64 {
    let ratio = |counted: &Counted| {
        // The lowest one is what GPT counts. With less than that, there was much that didn't count,
        // but what stays may.
        (counted.tokens as f64 / counted.estimate.max(1) as f64).clamp(0.6, 8.0)
    };
    let counted = &state.carried.counted;
    let this = counted.get(family(&state.carried.model.model));
    // Most of a small request is the system prompt and the tools. That says little about a long
    // conversation.
    let least = estimate(state, state.history.len()) / 4;
    match this.filter(|counted| counted.estimate >= least) {
        Some(counted) => ratio(counted),
        // Maybe this is the model that counts the most.
        None => counted.values().map(ratio).fold(1.0, f64::max),
    }
}

/// Models of one family count alike, such as `gpt-6-sol` and `gpt-6-luna`.
pub(super) fn family(model: &str) -> &str {
    model.split('-').next().unwrap_or(model)
}

/// Our own estimate for a request with this many messages.
pub(super) fn estimate(state: &State, messages: usize) -> u64 {
    let head = state.stretch.as_ref();
    let fixed = head.map_or(0, |head| fixed(&head.system, &head.tools));
    fixed + tokens_for(&state.carried.model, &state.history[..messages])
}

/// The most tokens the next request may have. If the server has rejected one, it's half of that,
/// and half as many again each time.
pub(super) fn limit(state: &State, setup: &Setup) -> u64 {
    let trouble = &state.carried.trouble;
    let limit = model_limit(&state.carried.model, &setup.limits);
    let limit = limit.min(trouble.rejected.unwrap_or(u64::MAX));
    (limit >> trouble.too_long.min(16)).max(1)
}

/// The same for a request that is sent now. After a long break, all of it costs the full price, just
/// like a fresh stretch. So that's the cheapest moment to start one.
fn limit_at(state: &State, setup: &Setup, now: Timestamp) -> u64 {
    let limit = limit(state, setup);
    match is_after_break(state, now) {
        true => limit.min(setup.limits.after_break),
        false => limit,
    }
}

/// Whether the last request was so long ago that the server doesn't have the conversation in its
/// cache any more. One that has just been made small doesn't count, and neither does an adopted one,
/// which is small from the start.
fn is_after_break(state: &State, now: Timestamp) -> bool {
    is_forgotten(state, now, cache_minutes(state).max(HOUR))
}

/// How long the server keeps this conversation after a request.
fn cache_minutes(state: &State) -> u32 {
    let model = &state.carried.model;
    let is_short = state.stretch.as_ref().is_some_and(|head| head.short_cache);
    let short = model.short_cache_minutes.filter(|_| is_short);
    short.or(model.cache_minutes).unwrap_or(HOUR)
}

/// See [`Agent::is_cached`](super::Agent::is_cached).
pub(super) fn is_cached(state: &State, now: Timestamp) -> bool {
    let model = &state.carried.model;
    let answered = state.answered.as_ref().map_or(0, |it| it.asked);
    let mut whom = state.whom[..answered].iter();
    let has_replied = whom.any(|it| it.model == model.model && it.effort == model.effort);
    has_replied && !is_forgotten(state, now, cache_minutes(state))
}

/// Whether the last request was sent this many minutes ago, or earlier, and the server hasn't
/// promised to keep the conversation for longer.
fn is_forgotten(state: &State, now: Timestamp, minutes: u32) -> bool {
    let is_over = |start: Timestamp, minutes: u32| {
        now.since(start) >= Duration::from_secs(60 * u64::from(minutes))
    };
    let (carried, model) = (&state.carried, &state.carried.model);
    let is_own = |message: &Arc<Message>| match &**message {
        Message::Assistant(reply) => reply.model == model.model,
        _ => false,
    };
    let is_promised = match (&state.stretch, model.cache_minutes_from_start) {
        (Some(head), Some(minutes)) if !is_over(head.began, minutes) => {
            // If it has never answered in this stretch, its server doesn't know it.
            state.history[head.messages..].iter().rev().any(is_own)
        }
        _ => false,
    };
    !is_promised && carried.asked.is_some_and(|asked| is_over(asked, minutes))
}

/// The most tokens a request to this model may have if nothing goes wrong.
fn model_limit(model: &ModelChoice, limits: &Limits) -> u64 {
    limits.context.min(model.context_limit())
}

/// What the shares of a fresh stretch are of. In a long context, it's as small as in any other, so
/// it starts at the normal price again.
pub(super) fn whole(model: &ModelChoice, limits: &Limits) -> u64 {
    let limit = model_limit(model, limits);
    limit.min(model.limit(false)).min(LARGEST_WHOLE)
}

/// How many tokens the next request has.
fn used(state: &State, setup: &Setup) -> u64 {
    match &state.stretch {
        Some(_) => size(state),
        None => {
            let history = tokens_for(&state.carried.model, &state.history);
            fixed(&setup.system, &setup.tools) + history
        }
    }
}

/// The same once there's a stretch. The part that the server has already counted is exact.
pub(super) fn size(state: &State) -> u64 {
    let model = &state.carried.model;
    let is_alike = |measured: &&Measured| family(&measured.model) == family(&model.model);
    let (known, new) = match state.measured.as_ref().filter(is_alike) {
        Some(measured) => {
            let new = &state.history[measured.messages..];
            (measured.tokens, tokens_for(model, new))
        }
        None => (0, estimate(state, state.history.len())),
    };
    known + (new as f64 * ratio(state)) as u64
}

/// See [`ModelRequest::expected`](crate::model::ModelRequest::expected).
pub(super) fn expected(state: &State, now: Timestamp) -> Expected {
    let input = size(state);
    let known = state.measured.as_ref().filter(|_| is_cached(state, now));
    Expected {
        input,
        cached: known.map_or(0, |known| known.tokens.min(input)),
    }
}

pub(super) fn context_use(state: &State, setup: &Setup) -> ContextUse {
    ContextUse {
        used: used(state, setup),
        limit: limit(state, setup),
    }
}

fn fixed(system: &str, tools: &[ToolSpec]) -> u64 {
    text_tokens(fixed_size(system, tools))
}

/// The same in bytes.
pub(super) fn fixed_size(system: &str, tools: &[ToolSpec]) -> usize {
    let tools = tools
        .iter()
        .map(|tool| tool.description.len() + tool.parameters.to_string().len());
    system.len() + tools.sum::<usize>()
}

pub(super) fn tokens(history: &[Arc<Message>]) -> u64 {
    history.iter().map(|message| message_tokens(message)).sum()
}

/// The same without recordings that this model doesn't get to hear. Many of them can be as long as a whole
/// conversation, so another model would start with a summary for nothing.
fn tokens_for(model: &ModelChoice, history: &[Arc<Message>]) -> u64 {
    let unheard = |message: &Arc<Message>| {
        let recordings = message.parts().iter().filter(|it| it.is_recording());
        recordings.map(part_tokens).sum::<u64>()
    };
    let unheard: u64 = match model.accepts_audio {
        true => 0,
        false => history.iter().map(unheard).sum(),
    };
    tokens(history) - unheard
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
            text_tokens(written.sum()).max(native as u64 / 4)
        }
    };
    size + 8
}

/// How many tokens are left of a message that was [cut] as much as possible. Images and recordings don't
/// count: if there are too many, the server says so, and then they go out.
fn least_tokens(message: &Message) -> u64 {
    if let Message::Assistant(_) = message {
        return message_tokens(message);
    }
    let least = message.parts().iter().map(|part| match part {
        // The cut gets shorter by half each time, so it can end just before that.
        Part::Text(text) => text_tokens(text.len().min(2 * SHORTEST_CUT)),
        Part::Image { .. } | Part::File { .. } => 0,
    });
    least.sum::<u64>() + 8
}

fn parts_tokens(parts: &[Part]) -> u64 {
    parts.iter().map(part_tokens).sum()
}

fn part_tokens(part: &Part) -> u64 {
    match part {
        Part::Text(text) => text_tokens(text.len()),
        Part::File {
            millis: Some(millis),
            ..
        } => recording_tokens(*millis),
        Part::Image { .. } | Part::File { .. } => IMAGE,
    }
}

/// Roughly what a recording costs that's this long.
pub fn recording_tokens(millis: u64) -> u64 {
    millis.saturating_mul(SECOND) / 1_000
}

/// See [the module](self).
pub(super) fn text_tokens(bytes: usize) -> u64 {
    bytes as u64 * 3 / 7
}

/// What there is in a message besides its text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Others {
    pub images: u32,
    pub recordings: u32,
}

impl Others {
    pub fn count(&mut self, part: &Part) {
        match part {
            Part::Text(_) => {}
            Part::Image { .. } => self.images += 1,
            Part::File { .. } => self.recordings += u32::from(part.is_recording()),
        }
    }
}

impl AddAssign for Others {
    fn add_assign(&mut self, more: Self) {
        self.images += more.images;
        self.recordings += more.recordings;
    }
}

fn text_size(parts: &[Part]) -> (usize, Others) {
    let mut others = Others::default();
    parts.iter().for_each(|part| others.count(part));
    let bytes = parts.iter().map(|part| match part {
        Part::Text(text) => text.len(),
        Part::Image { .. } | Part::File { .. } => 0,
    });
    (bytes.sum(), others)
}

/// The IDs of all calls in a history, to name one of them by its end.
struct Ends(Vec<String>);

impl Ends {
    fn of_calls(history: &[Arc<Message>]) -> Self {
        let ids = history.iter().filter_map(|message| match &**message {
            Message::ToolResult(result) => result.execution,
            _ => None,
        });
        Self(ids.map(|id| id.to_string()).collect())
    }

    /// Long enough that no other call in there ends the same. If one that the agent doesn't see any more
    /// does, the command shows both.
    fn of(&self, id: ExecutionId) -> String {
        let id = id.to_string();
        let end = |length: usize| &id[id.len() - length..];
        let is_enough = |length: &usize| {
            let same = self.0.iter().filter(|it| it.ends_with(end(*length)));
            same.count() <= 1
        };
        let length = (SHORTEST_END..id.len()).find(is_enough);
        end(length.unwrap_or(id.len())).to_owned()
    }
}

/// Clears bulky tool output, images, recordings and the thinking. Also returns how many outputs and how many
/// of the others that were. What the user says `against` a call isn't an output.
fn clear(
    history: &[Arc<Message>],
    against: &[Arc<Message>],
    ends: &Ends,
) -> (Vec<Arc<Message>>, u32, Others) {
    let (mut count, mut all_others) = (0, Others::default());
    let history = history
        .iter()
        .map(|message| {
            let Message::ToolResult(result) = &**message else {
                return without_original(message);
            };
            let (bytes, others) = text_size(&result.parts);
            if (bytes <= BULKY && others == Others::default()) || is_among(message, against) {
                return message.clone();
            }
            all_others += others;
            let mut result = result.clone();
            if bytes <= BULKY {
                result.parts = replace_in(&result.parts, words::cleared);
            } else {
                count += 1;
                let id = result.execution.map(|id| ends.of(id));
                let text = words::output_cleared(bytes, others, id.as_deref());
                result.parts = vec![Part::Text(text)];
            }
            Arc::new(Message::ToolResult(result))
        })
        .collect();
    (history, count, all_others)
}

/// What the model gets to write a summary of it.
fn to_summarise(
    state: &State,
    now: Timestamp,
    sizes: &Sizes,
    material: &Material,
    telling: Option<&Telling>,
) -> Plan {
    let (model, trouble) = (&state.carried.model, &state.carried.trouble);
    let was_too_much = trouble.too_long > 0 || trouble.too_large > 0;
    let is_accepted = !was_too_much && state.refused().is_none();
    let is_cached = !is_forgotten(state, now, cache_minutes(state));
    let last = state.measured.as_ref();
    let last = last.filter(|_| is_accepted && is_cached && telling.is_none());
    if let Some(last) = last.filter(|last| model.can_repeat(last)) {
        let mut history = state.history[..last.sent].to_vec();
        history.push(Arc::new(Message::User(words::note(words::SUMMARISE))));
        return Plan::Summarise(history, None);
    }
    // Anything else costs the full price, and it has to fit. So it's only told what has happened.
    let room = sizes.told.saturating_sub(sizes.fixed);
    let story = Story {
        history: &material.history,
        against: &material.against,
        sayings: &material.sayings,
        summary: material.summary,
        told: telling.map(|telling| Beginning {
            summary: &telling.summary,
            until: telling.until,
            requests: telling.requests,
        }),
    };
    let Told { text, until } = retell(&story, room);
    let text = words::summarise_told(&text, telling.is_some(), until.is_some());
    let history = vec![Arc::new(Message::User(words::note(text)))];
    Plan::Summarise(history, until)
}

/// Cuts the longest texts until everything fits, or until nothing long is left. What the model
/// has written itself stays.
pub(super) fn cut(
    mut history: Vec<Arc<Message>>,
    sayings: &Sayings,
    room: u64,
) -> Vec<Arc<Message>> {
    let longest = usize::try_from(room.saturating_mul(2)).unwrap_or(usize::MAX);
    // Even if there's no room at all, for example because the system prompt is huge, this helps.
    let mut longest = longest.max(SHORTEST_CUT);
    let ends = Ends::of_calls(&history);
    let of_user: Vec<_> = history.iter().map(|it| sayings.how_to_read(it)).collect();
    while tokens(&history) > room && longest >= SHORTEST_CUT {
        for (message, of_user) in history.iter_mut().zip(&of_user) {
            let parts = match &**message {
                Message::User(message) => &message.parts,
                Message::ToolResult(result) => &result.parts,
                Message::Assistant(_) => continue,
            };
            let too_long = |part: &Part| matches!(part, Part::Text(text) if text.len() > longest);
            if !parts.iter().any(too_long) {
                continue;
            }
            let how = match &**message {
                Message::ToolResult(result) => {
                    let id = result.execution.map(|id| ends.of(id));
                    id.map(|id| words::see_output(&id))
                }
                _ => of_user.clone(),
            };
            if let Some(parts) = Arc::make_mut(message).parts_mut() {
                cut_parts(parts, longest, how.as_deref());
            }
        }
        longest /= 2;
    }
    history
}

/// `how` says how to see all of it.
pub(super) fn cut_parts(parts: &mut [Part], longest: usize, how: Option<&str>) {
    for part in parts {
        let Part::Text(text) = part else { continue };
        if text.len() > longest {
            *text = without_middle(text, longest / 2, longest / 2, how);
        }
    }
}

/// Leaves out the middle of a text if it has more bytes than this.
pub(super) fn shorten(text: &str, longest: usize) -> String {
    match text.len() <= longest {
        true => text.to_owned(),
        false => without_middle(text, longest / 2, longest / 2, None),
    }
}

/// Leaves so many bytes at the start of a text and at its end. `how` says how to see all of it.
pub(super) fn without_middle(text: &str, start: usize, end: usize, how: Option<&str>) -> String {
    let start = text.floor_char_boundary(start);
    let end = text.ceil_char_boundary(text.len() - end);
    // It may have been cut before.
    let known = words::find_left_out(&text[start..end]);
    let known = known.map_or(0, |(note, bytes)| bytes.saturating_sub(note.len()));
    let note = words::left_out(end - start + known, how);
    format!("{}{note}{}", &text[..start], &text[end..])
}

/// Without everything that a server could reject: images and recordings, and replies in their original form.
fn plain(history: &[Arc<Message>]) -> Vec<Arc<Message>> {
    history
        .iter()
        .map(|message| match &**message {
            Message::Assistant(_) => without_original(message),
            _ => replace(message, words::taken_out),
        })
        .collect()
}

/// If the model had only been thinking when it had to [make way](StopReason::made_way), nothing is
/// left that it could read, and it doesn't get that reply any more. For people, it stays.
///
/// [`StopReason::made_way`]: crate::message::StopReason::made_way
pub(super) fn without_original(message: &Arc<Message>) -> Arc<Message> {
    match &**message {
        Message::Assistant(reply) if reply.native.is_some() => {
            Arc::new(Message::Assistant(AssistantMessage {
                native: None,
                ..reply.clone()
            }))
        }
        _ => message.clone(),
    }
}

/// The history as this model can take it.
pub(super) fn readable(history: &[Arc<Message>], model: &ModelChoice) -> Vec<Arc<Message>> {
    history
        .iter()
        .map(|message| {
            replace(message, |part| {
                (!model.takes(part)).then(|| words::instead_of(part))
            })
        })
        .collect()
}

/// The message without the images and recordings that this model gets from it. `None` if there are none.
pub(super) fn without_files(message: &Message, model: &ModelChoice) -> Option<Arc<Message>> {
    let goes = |part: &Part| part.blob().is_some() && model.takes(part);
    if !message.parts().iter().any(goes) {
        return None;
    }
    let mut message = message.clone();
    let parts = message.parts_mut()?;
    parts.retain(|part| !goes(part));
    if parts.is_empty() {
        parts.push(Part::Text(words::REJECTED.into()));
    }
    Some(Arc::new(message))
}

/// Puts a text in the place of each part that there's one for.
fn replace(message: &Arc<Message>, instead: impl Fn(&Part) -> Option<String>) -> Arc<Message> {
    let mut message = message.clone();
    if message.parts().iter().any(|part| part.blob().is_some())
        && let Some(parts) = Arc::make_mut(&mut message).parts_mut()
    {
        *parts = replace_in(parts, instead);
    }
    message
}

pub(super) fn replace_in(parts: &[Part], instead: impl Fn(&Part) -> Option<String>) -> Vec<Part> {
    let parts = parts.iter();
    parts
        .map(|part| instead(part).map_or_else(|| part.clone(), Part::Text))
        .collect()
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::message::ToolResult;

    #[test]
    fn no_two_calls_have_the_same_name() {
        let id = |number: u128| ExecutionId(Uuid::from_u128(number));
        let result = |execution| {
            Arc::new(Message::ToolResult(ToolResult {
                call_id: "same".into(),
                parts: Vec::new(),
                is_error: false,
                execution,
            }))
        };
        let all = [0x1_00aa_bbcc, 0x2_00aa_bbcc, 0x1_22aa_bbcc, 0xffff].map(id);
        // An older version hasn't noted the ID of the last one.
        let history = all.iter().copied().map(Some).chain([None]).map(result);
        let ends = Ends::of_calls(&history.collect::<Vec<_>>());
        assert_eq!(
            all.map(|id| ends.of(id)),
            ["100aabbcc", "200aabbcc", "2aabbcc", "00ffff"]
        );
    }
}
