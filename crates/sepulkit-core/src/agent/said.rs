//! What the user has said, for when there's no room for a whole conversation.
//!
//! What a tool has returned can be looked up again, and what the agent has done can be summarised.
//! But only the user knows what they have decided, and that may be a single sentence from weeks ago.
//! So their words go last, and neither because they're old nor because something else is long:
//!
//! - The longest texts are cut in the middle, all to the same length. So short ones stay word for
//!   word. If that isn't enough, only the beginning is left of the long ones.
//! - If there are too many even for that, some are missing, and a note says so. Short ones are mostly
//!   decisions, and long ones are mostly material, so those go first. Among those that are alike, the
//!   first ones say what it's all about, and the last ones are what matters now.
//!
//! Nothing goes without a trace. The notes have the command with which the agent gets to read it after
//! all. For that, the [state](super::state::State::sayings) knows where all of it comes from.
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

use std::{
    collections::{HashMap, VecDeque},
    mem,
    ops::Range,
    sync::Arc,
};

use super::{
    context::{replace_in, text_tokens, without_middle},
    record::{Missing, Saying},
    state::tool_calls,
    words,
};
use crate::message::{AssistantMessage, AssistantPart, Author, Message, Part, UserMessage};

/// Texts of up to this many bytes stay whole for as long as there's any room for it.
const NOT_LONG: usize = 1_000;
/// Texts of up to this many bytes are never cut.
const SHORT: usize = 200;
/// No longer text gets shorter than this. It's enough to see what it's about.
const SHORTEST: usize = 60;
/// More than enough for the note in the place of what's left out of a text.
const NOTE: usize = 88;
/// The same for the one about everything that isn't whole, in tokens.
const GAP: u64 = 130;
/// A prompt of up to this many bytes may be no more than an answer.
const LONGEST_ANSWER: usize = 200;
/// So many bytes of what the agent had said last are enough to understand it.
const LONGEST_QUESTION: usize = 500;

/// Where the user's words in a history come from. It knows the messages themselves, because their places
/// change.
#[derive(Clone, Default)]
pub(super) struct Sayings(HashMap<usize, (Arc<Message>, Saying)>);

impl Sayings {
    pub fn new(history: &[Arc<Message>], sayings: &[Saying]) -> Self {
        let mut all = Self::default();
        for saying in sayings {
            if let Some(message) = history.get(saying.place) {
                all.add(message, *saying);
            }
        }
        all
    }

    pub fn add(&mut self, message: &Arc<Message>, saying: Saying) {
        let known = (message.clone(), saying);
        self.0.insert(Arc::as_ptr(message).addr(), known);
    }

    fn of(&self, message: &Arc<Message>) -> Option<Saying> {
        let known = self.0.get(&Arc::as_ptr(message).addr());
        known.map(|(_, saying)| *saying)
    }

    /// Gives those among these messages their numbers, from the first one to the last one.
    pub fn count<'a>(&mut self, messages: impl Iterator<Item = &'a Arc<Message>>) {
        let mut number = 0;
        for message in messages {
            if let Some((_, saying)) = self.0.get_mut(&Arc::as_ptr(message).addr()) {
                number += 1;
                saying.origin.number = number;
            }
        }
    }

    /// How to read all of this message. `None` if it isn't from the user, or if nobody knows.
    pub fn how_to_read(&self, message: &Arc<Message>) -> Option<String> {
        let saying = self.of(message).filter(|it| it.missing.is_none());
        saying.map(|it| words::read_prompt(it.origin.turn))
    }

    /// Those that are in this history, with their places there.
    pub fn in_history(&self, history: &[Arc<Message>]) -> Vec<Saying> {
        let messages = history.iter().enumerate();
        let sayings = messages.filter_map(|(place, message)| {
            let saying = self.of(message)?;
            Some(Saying { place, ..saying })
        });
        sayings.collect()
    }

    /// Whether this says that something is missing in its place.
    pub fn is_gap(&self, message: &Arc<Message>) -> bool {
        let is_known = self.of(message).is_some_and(|it| it.missing.is_some());
        is_known || matches!(&**message, Message::User(note) if words::says_some_are_missing(note))
    }
}

#[derive(Default)]
pub(super) struct Said {
    /// In their order.
    all: Vec<Item>,
    /// It's for somebody who can't look at anything.
    only_told: bool,
}

pub(super) enum Item {
    Said(Statement),
    /// There's only one of these.
    Missing(Gap),
}

impl Item {
    fn at(&self) -> usize {
        match self {
            Self::Said(it) => it.at,
            Self::Missing(gap) => gap.at,
        }
    }
}

/// Something that the user has said, and what has to be known about it.
pub(super) struct Statement {
    /// Its place in the history.
    pub at: usize,
    pub message: UserMessage,
    /// `None` if an earlier version didn't save it.
    saying: Option<Saying>,
    /// What it answers, and the place of that.
    pub question: Option<(usize, String)>,
    /// If the user has stopped the agent after this, the place of the note about it.
    pub stopped: Option<usize>,
}

/// Words of the user that aren't there, or not as a whole.
#[derive(Clone, Copy)]
pub(super) struct Gap {
    /// The place in the history where the first ones were.
    pub at: usize,
    /// `None` if nobody knows which ones.
    pub what: Option<Saying>,
}

impl Gap {
    /// A cut one doesn't count as missing.
    fn of(statement: &Statement, is_missing: bool) -> Self {
        let only = |saying: Saying| Saying {
            missing: Some(Missing {
                count: is_missing.into(),
                last: saying.origin,
            }),
            ..saying
        };
        Self {
            at: statement.at,
            what: statement.saying.map(only),
        }
    }

    /// Together with others that come later in the history. They can be older than the last ones of these, because
    /// not all in between were missing.
    fn with(self, later: Self) -> Self {
        let both = self.what.zip(later.what).and_then(|(a, b)| {
            let (of_a, of_b) = (a.missing?, b.missing?);
            let missing = Missing {
                count: of_a.count + of_b.count,
                last: [of_a.last, of_b.last]
                    .into_iter()
                    .max_by_key(|it| it.number)?,
            };
            Some(Saying {
                origin: [a.origin, b.origin]
                    .into_iter()
                    .min_by_key(|it| it.number)?,
                missing: Some(missing),
                ..a
            })
        });
        Self {
            at: self.at,
            what: both,
        }
    }

    fn note(&self) -> UserMessage {
        words::note(words::prompts_missing(self.what.as_ref()))
    }
}

impl Statement {
    fn new(at: usize, parts: Vec<Part>, saying: Option<Saying>) -> Self {
        let author = Author::User;
        Self {
            at,
            message: UserMessage { author, parts },
            saying,
            question: None,
            stopped: None,
        }
    }

    fn lengths(&self) -> impl Iterator<Item = usize> {
        let question = self.question.iter().map(|(_, text)| text.len());
        lengths(&self.message).chain(question)
    }

    /// How many tokens it has if no long text is longer than this.
    fn size(&self, longest: usize) -> u64 {
        let parts = lengths(&self.message).map(|length| text_tokens(left_of(length, longest)));
        let question = self.question.as_ref().map_or(0, |(_, text)| {
            note_tokens(words::asked("").len() + left_of(text.len(), longest))
        });
        let stopped = self
            .stopped
            .map_or(0, |_| note_tokens(words::STOPPED.len()));
        parts.sum::<u64>() + 8 + question + stopped
    }

    /// Whether the user hasn't written much. What comes after the first text is mostly attached.
    fn is_short(&self) -> bool {
        let mut texts = self.message.parts.iter().filter_map(|part| match part {
            Part::Text(text) => Some(text),
            Part::Image { .. } | Part::File { .. } => None,
        });
        // What's left of a long one can be as short.
        let is_whole = |text: &String| text.len() <= SHORT && words::find_left_out(text).is_none();
        texts.next().is_none_or(is_whole)
    }

    /// Whether something of it is left out, now or since an earlier stretch.
    fn is_cut(&self) -> bool {
        let is_cut =
            |part: &Part| matches!(part, Part::Text(text) if words::find_left_out(text).is_some());
        self.message.parts.iter().any(is_cut)
    }

    fn shorten(&mut self, longest: usize, only_told: bool) {
        let saying = self.saying.filter(|_| !only_told);
        let how = saying.map(|it| words::read_prompt(it.origin.turn));
        for part in &mut self.message.parts {
            if let Part::Text(text) = part {
                cut(text, longest, how.as_deref());
            }
        }
        if let Some((_, text)) = &mut self.question {
            cut(text, longest, None);
        }
    }

    fn into_messages(self) -> impl Iterator<Item = (UserMessage, Option<Saying>)> {
        let question = self
            .question
            .map(|(_, text)| words::note(words::asked(&text)));
        let stopped = self.stopped.map(|_| words::note(words::STOPPED));
        let (question, stopped) = (question.map(|it| (it, None)), stopped.map(|it| (it, None)));
        [question, Some((self.message, self.saying)), stopped]
            .into_iter()
            .flatten()
    }
}

/// How many bytes are left of a text if no long one is longer than this.
fn left_of(length: usize, longest: usize) -> usize {
    match length {
        0..=SHORT => length,
        _ => length.min(longest.saturating_add(NOTE)),
    }
}

/// Cuts a long text to this many bytes. `how` says how to read all of it.
fn cut(text: &mut String, longest: usize, how: Option<&str>) {
    if text.len() == left_of(text.len(), longest) {
        return;
    }
    let (start, end) = match longest {
        0..SHORT => (longest, 0),
        _ => (longest / 2, longest / 2),
    };
    *text = without_middle(text, start, end, how);
}

impl Said {
    /// Everything that the user has said in this history, with a text `instead` of each image and each
    /// recording. `against` has the results of the calls that they didn't allow.
    pub fn in_history(
        history: &[Arc<Message>],
        against: &[Arc<Message>],
        sayings: &Sayings,
        instead: fn(&Part) -> Option<String>,
    ) -> Self {
        let mut said = Self::default();
        let mut calls = VecDeque::new();
        for (at, message) in history.iter().enumerate() {
            match &**message {
                Message::User(prompt) if prompt.author == Author::User => {
                    if let Some(automation) = words::automation_of(prompt) {
                        said.forget_automation(automation);
                    }
                    let parts = replace_in(&prompt.parts, instead);
                    let mut statement = Statement::new(at, parts, sayings.of(message));
                    statement.question = question_before(prompt, &history[..at]);
                    said.all.push(Item::Said(statement));
                }
                Message::User(_) if sayings.is_gap(message) => {
                    let what = sayings.of(message);
                    said.all.push(Item::Missing(Gap { at, what }));
                }
                Message::User(note) => {
                    if *note == words::note(words::STOPPED)
                        && let Some(Item::Said(last)) = said.all.last_mut()
                    {
                        last.stopped = Some(at);
                    }
                }
                Message::Assistant(reply) => calls = tool_calls(reply).collect(),
                Message::ToolResult(result) => {
                    let call = calls.pop_front();
                    if is_among(message, against)
                        && let Some(Part::Text(text)) = result.parts.first()
                        && let Some(texts) = words::said_against(call, text)
                    {
                        let parts = texts.map(Part::Text).into();
                        let statement = Statement::new(at, parts, sayings.of(message));
                        said.all.push(Item::Said(statement));
                    }
                }
            }
        }
        said
    }

    /// Only what was said in this part of the history.
    pub fn only(mut self, places: Range<usize>) -> Self {
        self.all.retain(|it| places.contains(&it.at()));
        self
    }

    /// The same for somebody who can't look at anything, so nothing says how to do that.
    pub fn only_told(self) -> Self {
        Self {
            only_told: true,
            ..self
        }
    }

    fn forget_automation(&mut self, id: &str) {
        let is_from_it = |it: &Item| match it {
            Item::Said(it) => words::automation_of(&it.message) == Some(id),
            Item::Missing(_) => false,
        };
        self.all.retain(|it| !is_from_it(it));
    }

    fn statements(&self) -> impl Iterator<Item = &Statement> {
        self.all.iter().filter_map(|it| match it {
            Item::Said(it) => Some(it),
            Item::Missing(_) => None,
        })
    }

    fn statements_mut(&mut self) -> impl Iterator<Item = &mut Statement> {
        self.all.iter_mut().filter_map(|it| match it {
            Item::Said(it) => Some(it),
            Item::Missing(_) => None,
        })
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

    /// How many tokens it has if no long text is longer than this.
    fn size(&self, longest: usize) -> u64 {
        self.sizes(longest).map(|(_, size)| size).sum()
    }

    /// The same for each of them, with its place in the history.
    pub fn sizes(&self, longest: usize) -> impl Iterator<Item = (usize, u64)> {
        self.all.iter().map(move |it| match it {
            Item::Said(said) => (said.at, said.size(longest)),
            Item::Missing(gap) => (gap.at, GAP),
        })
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
        let lengths = self.statements().flat_map(Statement::lengths);
        let (mut fits, mut too_long) = (SHORTEST, lengths.max().unwrap_or(0));
        // An earlier version has cut some without it.
        let needs_note = self.cut().next().is_some() && self.note().is_none();
        if self.size(too_long) + if needs_note { GAP } else { 0 } <= room {
            self.note_what_is_cut();
            return self;
        }
        let room = room.saturating_sub(GAP);
        self.forget_questions(room);
        if self.size_of_statements(fits) > room {
            self.leave_out(room);
        }
        while fits + 1 < too_long {
            let middle = usize::midpoint(fits, too_long);
            match self.size_of_statements(middle) <= room {
                true => fits = middle,
                false => too_long = middle,
            }
        }
        let only_told = self.only_told;
        self.statements_mut()
            .for_each(|it| it.shorten(fits, only_told));
        self.note_what_is_cut();
        self
    }

    fn size_of_statements(&self, longest: usize) -> u64 {
        self.statements().map(|it| it.size(longest)).sum()
    }

    /// The one command in the note shows everything that isn't whole here, also what's only cut. Small models
    /// take that one, and overlook those in the middle of old prompts. Without it, GPT-6 Luna mostly said that it
    /// had never heard of something.
    fn note_what_is_cut(&mut self) {
        let cut = self.cut().map(|it| Gap::of(it, false)).reduce(Gap::with);
        let Some(cut) = cut.filter(|_| !self.only_told) else {
            return;
        };
        match self.note() {
            Some(gap) => *gap = gap.with(cut),
            None => {
                let first = self.all.iter().position(|it| it.at() == cut.at);
                self.all.insert(first.unwrap_or(0), Item::Missing(cut));
            }
        }
    }

    /// Those that aren't whole.
    fn cut(&self) -> impl Iterator<Item = &Statement> {
        self.statements().filter(|it| it.is_cut())
    }

    fn note(&mut self) -> Option<&mut Gap> {
        self.all.iter_mut().find_map(|it| match it {
            Item::Missing(gap) => Some(gap),
            Item::Said(_) => None,
        })
    }

    /// The user's own words are more important, so these go first, beginning with the oldest.
    fn forget_questions(&mut self, room: u64) {
        let mut too_much = self.size_of_statements(SHORTEST).saturating_sub(room);
        for statement in self.statements_mut() {
            if too_much == 0 {
                break;
            }
            let before = statement.size(SHORTEST);
            statement.question = None;
            too_much = too_much.saturating_sub(before - statement.size(SHORTEST));
        }
    }

    /// Leaves out as many as necessary, and as few short ones as possible.
    fn leave_out(&mut self, room: u64) {
        let places = self.all.iter().enumerate();
        let said = places.filter_map(|(place, it)| match it {
            Item::Said(it) => Some((place, it.is_short())),
            Item::Missing(_) => None,
        });
        let said: Vec<(usize, bool)> = said.collect();
        let of_kind = |is_short: bool| {
            let those = said.iter().filter(move |(_, it)| *it == is_short);
            from_both_ends(those.map(|(place, _)| *place).collect())
        };
        let mut stays = vec![false; self.all.len()];
        let mut size = 0;
        // Whether there's so much room for this one as well.
        let mut keeps = |place: usize, room: u64| {
            if let (Item::Said(statement), false) = (&self.all[place], stays[place]) {
                let more = statement.size(SHORTEST);
                stays[place] = size + more <= room;
                size += if stays[place] { more } else { 0 };
            }
            stays[place]
        };
        for (place, _) in said.first().into_iter().chain(said.last()) {
            keeps(*place, room);
        }
        // Some of the long ones should have a place as well.
        let mut short = of_kind(true).peekable();
        while short.next_if(|it| keeps(*it, room / 4 * 3)).is_some() {}
        let _ = of_kind(false).all(|it| keeps(it, room));
        let _ = short.all(|it| keeps(it, room));

        let (mut all, mut gap) = (Vec::with_capacity(self.all.len()), None::<(usize, Gap)>);
        for (item, stays) in mem::take(&mut self.all).into_iter().zip(stays) {
            let more = match item {
                Item::Said(statement) if !stays => Gap::of(&statement, true),
                Item::Missing(gap) => gap,
                said => {
                    all.push(said);
                    continue;
                }
            };
            gap = Some(match gap {
                Some((place, before)) => (place, before.with(more)),
                None => (all.len(), more),
            });
        }
        if let Some((place, gap)) = gap {
            all.insert(place, Item::Missing(gap));
        }
        self.all = all;
    }

    /// For the history of a fresh stretch. From then on, `sayings` knows where these messages come from.
    pub fn into_history(self, sayings: &mut Sayings) -> Vec<Arc<Message>> {
        let mut all = Vec::new();
        for item in self.all {
            match item {
                Item::Said(it) => all.extend(it.into_messages()),
                Item::Missing(gap) => all.push((gap.note(), gap.what)),
            }
        }
        let add = |(message, saying)| {
            let message = Arc::new(Message::User(message));
            if let Some(saying) = saying {
                sayings.add(&message, saying);
            }
            message
        };
        all.into_iter().map(add).collect()
    }

    /// Everything in its order.
    pub fn into_items(self) -> Vec<Item> {
        self.all
    }
}

/// The first one, the last one, the second one and so on.
fn from_both_ends(mut all: VecDeque<usize>) -> impl Iterator<Item = usize> {
    let mut is_first = false;
    std::iter::from_fn(move || {
        is_first = !is_first;
        match is_first {
            true => all.pop_front(),
            false => all.pop_back(),
        }
    })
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
