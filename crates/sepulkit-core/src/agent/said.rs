//! What the user has said, for when there's no room for a whole conversation.
//!
//! What a tool has returned can be looked up again, and what the agent has done can be summarised.
//! But only the user knows what they have decided, and that may be a single sentence from weeks ago.
//! So their words go last, and neither because they're old nor because something else is long:
//!
//! - The longest texts are cut in the middle, all to the same length. So short ones stay word for
//!   word.
//! - If there are too many even for that, some in the middle of the conversation are missing, and a
//!   note says so. The first ones say what it's all about, and the last ones are what matters now.
//!
//! Some of it means little alone. A "Yes" needs its question, and what the user has stopped is no
//! longer a wish. So notes say that, too.
//!
//! An automation says the same again and again, and all of that together could crowd out the rest. So
//! only its last prompt counts.
//!
//! Not all of it is in prompts. When users don't allow a call, they can say why, and that's part of
//! its result. Only the [state](super::state::State::against) knows which results these are. Any file
//! could have a text in it that looks the same.

use std::{collections::VecDeque, sync::Arc};

use super::{
    context::{replace_in, shorten, text_tokens},
    state::tool_calls,
    words,
};
use crate::message::{AssistantMessage, AssistantPart, Author, Message, Part, UserMessage};

/// Texts of up to this many bytes stay whole for as long as there's any room for it.
const NOT_LONG: usize = 1_000;
/// No text gets shorter than this.
const SHORTEST: usize = 200;
/// More than enough for the note in the middle of a text that is cut.
const NOTE: usize = 50;
/// A prompt of up to this many bytes may be no more than an answer.
const LONGEST_ANSWER: usize = 200;
/// So many bytes of what the agent had said last are enough to understand it.
const LONGEST_QUESTION: usize = 500;

#[derive(Default)]
pub(super) struct Said {
    /// In their order.
    all: Vec<Statement>,
    /// How many there are before the place where others are missing.
    gap: Option<usize>,
}

/// Something that the user has said, and what has to be known about it.
pub(super) struct Statement {
    /// Its place in the history.
    pub at: usize,
    pub message: UserMessage,
    /// What it answers, and the place of that.
    pub question: Option<(usize, String)>,
    /// If the user has stopped the agent after this, the place of the note about it.
    pub stopped: Option<usize>,
}

impl Statement {
    fn new(at: usize, parts: Vec<Part>) -> Self {
        let author = Author::User;
        Self {
            at,
            message: UserMessage { author, parts },
            question: None,
            stopped: None,
        }
    }

    fn lengths(&self) -> impl Iterator<Item = usize> {
        let question = self.question.iter().map(|(_, text)| text.len());
        lengths(&self.message).chain(question)
    }

    /// How many tokens it has if no text is longer than this.
    fn size(&self, longest: usize) -> u64 {
        let longest = longest.saturating_add(NOTE);
        let parts = lengths(&self.message).map(|length| text_tokens(length.min(longest)));
        let question = self.question.as_ref().map_or(0, |(_, text)| {
            note_tokens(words::asked("").len() + text.len().min(longest))
        });
        let stopped = self
            .stopped
            .map_or(0, |_| note_tokens(words::STOPPED.len()));
        parts.sum::<u64>() + 8 + question + stopped
    }

    fn shorten(&mut self, longest: usize) {
        let parts = self.message.parts.iter_mut().filter_map(|part| match part {
            Part::Text(text) => Some(text),
            Part::Image { .. } | Part::File { .. } => None,
        });
        for text in parts.chain(self.question.iter_mut().map(|(_, text)| text)) {
            if text.len() > longest + NOTE {
                *text = shorten(text, longest);
            }
        }
    }

    fn into_messages(self) -> impl Iterator<Item = UserMessage> {
        let question = self
            .question
            .map(|(_, text)| words::note(words::asked(&text)));
        let stopped = self.stopped.map(|_| words::note(words::STOPPED));
        [question, Some(self.message), stopped]
            .into_iter()
            .flatten()
    }
}

impl Said {
    /// Everything that the user has said in this history, with a text `instead` of each image and each
    /// recording. `against` has the results of the calls that they didn't allow.
    pub fn in_history(
        history: &[Arc<Message>],
        against: &[Arc<Message>],
        instead: fn(&Part) -> Option<String>,
    ) -> Self {
        let mut said = Self::default();
        let mut calls = VecDeque::new();
        for (at, message) in history.iter().enumerate() {
            match &**message {
                Message::User(message) if message.author == Author::User => {
                    if let Some(automation) = words::automation_of(message) {
                        said.forget_automation(automation);
                    }
                    let parts = replace_in(&message.parts, instead);
                    let mut statement = Statement::new(at, parts);
                    statement.question = question_before(message, &history[..at]);
                    said.all.push(statement);
                }
                Message::User(note) if is_gap(note) => said.gap = Some(said.all.len()),
                Message::User(note) => {
                    if *note == words::note(words::STOPPED)
                        && let Some(last) = said.all.last_mut()
                    {
                        last.stopped = Some(at);
                    }
                }
                Message::Assistant(reply) => calls = tool_calls(reply).collect(),
                Message::ToolResult(result) => {
                    let call = calls.pop_front();
                    if is_among(message, against)
                        && let Some(Part::Text(text)) = result.parts.first()
                        && let Some(text) = words::said_against(call, text)
                    {
                        let parts = vec![Part::Text(text)];
                        said.all.push(Statement::new(at, parts));
                    }
                }
            }
        }
        said
    }

    fn forget_automation(&mut self, id: &str) {
        let is_from_it = |it: &Statement| words::automation_of(&it.message) == Some(id);
        if let Some(gap) = &mut self.gap {
            let before = self.all[..*gap].iter();
            *gap -= before.filter(|it| is_from_it(it)).count();
        }
        self.all.retain(|it| !is_from_it(it));
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn tokens(&self) -> u64 {
        self.size(usize::MAX)
    }

    /// How many tokens it has if every long text is cut to [`NOT_LONG`].
    pub fn tokens_without_long_ones(&self) -> u64 {
        self.size(NOT_LONG)
    }

    /// How many tokens it has if no text is longer than this.
    fn size(&self, longest: usize) -> u64 {
        let gap = self
            .gap
            .map_or(0, |_| note_tokens(words::PROMPTS_MISSING.len()));
        self.all.iter().map(|it| it.size(longest)).sum::<u64>() + gap
    }

    /// Fits it into a fresh stretch, where it gets a tenth of the `whole`, or up to twice as much if
    /// there's a lot although hardly any of it is long.
    ///
    /// Long texts only get what's `free` next to everything else. But short ones stay in any case, and
    /// then something else has to get shorter.
    pub fn fit_into_stretch(self, whole: u64, free: u64) -> Self {
        let needed = self.tokens_without_long_ones();
        let share = needed.clamp(whole / 10, whole / 5);
        self.fit(share.min(free.max(needed)))
    }

    /// Leaves at most as many tokens as there's `room`.
    pub fn fit(mut self, room: u64) -> Self {
        let lengths = self.all.iter().flat_map(Statement::lengths);
        let (mut fits, mut too_long) = (SHORTEST, lengths.max().unwrap_or(0));
        if self.size(too_long) <= room {
            return self;
        }
        self.forget_questions(room);
        if self.size(fits) > room {
            self.leave_a_gap(room);
        }
        while fits + 1 < too_long {
            let middle = usize::midpoint(fits, too_long);
            match self.size(middle) <= room {
                true => fits = middle,
                false => too_long = middle,
            }
        }
        for statement in &mut self.all {
            statement.shorten(fits);
        }
        self
    }

    /// The user's own words are more important, so these go first, beginning with the oldest.
    fn forget_questions(&mut self, room: u64) {
        let mut too_much = self.size(SHORTEST).saturating_sub(room);
        for statement in &mut self.all {
            if too_much == 0 {
                break;
            }
            let before = statement.size(SHORTEST);
            statement.question = None;
            too_much = too_much.saturating_sub(before - statement.size(SHORTEST));
        }
    }

    /// Drops as many in the middle as necessary. If some are missing there already, it's still a
    /// single gap.
    fn leave_a_gap(&mut self, room: u64) {
        let room = room.saturating_sub(note_tokens(words::PROMPTS_MISSING.len()));
        let sizes = self.all.iter().map(|it| it.size(SHORTEST));
        let sizes: Vec<u64> = sizes.collect();
        let first = &sizes[..self.gap.unwrap_or(sizes.len())];
        let start = count_that_fit(first.iter(), room / 2);
        let left = room.saturating_sub(sizes[..start].iter().sum());
        let last = &sizes[self.gap.unwrap_or(start)..];
        let end = sizes.len() - count_that_fit(last.iter().rev(), left);
        self.all.drain(start..end);
        self.gap = Some(start);
    }

    /// For the history of a fresh stretch.
    pub fn into_history(mut self) -> Vec<Arc<Message>> {
        let messages = |all: Vec<Statement>| all.into_iter().flat_map(Statement::into_messages);
        let after_gap = self.all.split_off(self.gap.unwrap_or(self.all.len()));
        let gap = self.gap.map(|_| words::note(words::PROMPTS_MISSING));
        let all = messages(self.all).chain(gap).chain(messages(after_gap));
        all.map(|it| Arc::new(Message::User(it))).collect()
    }

    /// Everything in its order, and the place before which something is missing.
    pub fn into_statements(self) -> (Vec<Statement>, Option<usize>) {
        let after_gap = self.gap.and_then(|gap| self.all.get(gap)).map(|it| it.at);
        (self.all, after_gap)
    }
}

/// Whether this note says that some of the user's words are missing here.
pub(super) fn is_gap(note: &UserMessage) -> bool {
    *note == words::note(words::PROMPTS_MISSING)
}

/// Whether the user has written this.
pub(super) fn is_prompt(message: &Message) -> bool {
    matches!(message, Message::User(message) if message.author == Author::User)
}

/// What the agent had asked before this prompt, and where, if the user's words mean little without it.
/// `before` is the history up to there.
fn question_before(prompt: &UserMessage, before: &[Arc<Message>]) -> Option<(usize, String)> {
    let mut unanswered = None;
    for (at, before) in before.iter().enumerate().rev() {
        match &**before {
            Message::User(before) if before.author == Author::User => return None,
            Message::User(note) => {
                if let Some(question) = words::asked_in(note) {
                    return Some((at, question.to_owned()));
                }
            }
            Message::Assistant(reply) => {
                // The results follow in the order of the calls.
                let call = unanswered.and_then(|result| tool_calls(reply).nth(result - at - 1));
                let question = match (call, said_last(reply)) {
                    (Some(call), _) => Some(words::may_i(call)),
                    (None, Some(said)) => question_in(said),
                    (None, None) => continue,
                };
                let question = question.filter(|_| may_be_answer(prompt));
                return question.map(|question| (at, question));
            }
            Message::ToolResult(result) => {
                if result.parts == [Part::Text(words::NOT_ANSWERED.into())] {
                    unanswered = Some(at);
                }
            }
        }
    }
    None
}

/// The first prompt in `recent` may answer something in `old`, which the model doesn't get any more.
/// Then it gets a note about that.
pub(super) fn keep_question(old: &[Arc<Message>], recent: &mut Vec<Arc<Message>>) {
    let Some(first) = recent.iter().position(|message| is_prompt(message)) else {
        return;
    };
    let before = [old, &recent[..first]].concat();
    if let Message::User(prompt) = &*recent[first]
        && let Some((at, question)) = question_before(prompt, &before)
        && at < old.len()
    {
        let note = words::note(words::asked(&question));
        recent.insert(first, Arc::new(Message::User(note)));
    }
}

/// Whether a prompt is so short that it may be no more than an answer.
pub(super) fn may_be_answer(prompt: &UserMessage) -> bool {
    lengths(prompt).sum::<usize>() <= LONGEST_ANSWER
}

/// Whether it's the same one, and not only one that looks like it.
pub(super) fn is_among(message: &Arc<Message>, all: &[Arc<Message>]) -> bool {
    all.iter().any(|it| Arc::ptr_eq(it, message))
}

fn said_last(reply: &AssistantMessage) -> Option<&str> {
    let mut texts = reply.parts.iter().rev().filter_map(|part| match part {
        AssistantPart::Text(text) => Some(text.trim()),
        _ => None,
    });
    texts.find(|text| !text.is_empty())
}

/// The end of what the agent has said, if it asks something there. `None` if it doesn't.
fn question_in(text: &str) -> Option<String> {
    let asks = |text: &&str| text.contains(['?', '？', '؟']);
    let start = text.ceil_char_boundary(text.len().saturating_sub(LONGEST_QUESTION));
    let end = Some(&text[start..]).filter(asks)?;
    // Whole lines are easier to understand.
    let lines = end.split_once('\n').map(|(_, lines)| lines).filter(asks);
    let question = if start == 0 {
        end
    } else {
        lines.unwrap_or(end)
    };
    Some(question.trim().to_owned())
}

fn lengths(message: &UserMessage) -> impl Iterator<Item = usize> {
    message.parts.iter().map(|part| match part {
        Part::Text(text) => text.len(),
        Part::Image { .. } | Part::File { .. } => 0,
    })
}

/// The same as [`message_tokens`](super::context::message_tokens) for a note of so many bytes.
fn note_tokens(bytes: usize) -> u64 {
    text_tokens(bytes) + 8
}

/// How many of these fit, one after the other.
fn count_that_fit<'a>(sizes: impl Iterator<Item = &'a u64>, mut room: u64) -> usize {
    let fits = |size: &&u64| {
        let left = room.checked_sub(**size);
        room = left.unwrap_or(0);
        left.is_some()
    };
    sizes.take_while(fits).count()
}
