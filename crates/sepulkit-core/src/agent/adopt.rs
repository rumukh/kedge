//! What a model gets when an agent goes on with a conversation that another program has recorded.
//!
//! The calls in there are of tools that this agent doesn't have. A model that sees such calls would
//! make more of them. So it only gets notes that say what was done. What the user and the model have
//! said stays as it was.
//!
//! The most recent part has everything, with the same share as in any other
//! [fresh stretch](super::context). What's older comes without the outputs of the tools. What's older
//! still is replaced by a summary, if the other program has written one, and by what the user has
//! [said](super::said). If that's a lot, the oldest steps make room for it. If the result is large, the
//! agent writes a summary of its own soon after it goes on.
//!
//! Some programs have a tool that asks the user something. The answer is as good as any other prompt,
//! so the agent gets it as one.

use std::{collections::HashMap, sync::Arc};

use super::{
    Limits, Trust,
    context::{LARGEST_WHOLE, cut, cut_parts, message_tokens, shorten, tokens, whole},
    input::ModelChoice,
    record::{CallEnd, CallEnded, Entry, Origin, Record, Saying, Stretch, StretchReason, TurnEnd},
    said::{Said, Sayings, is_prompt, keep_question, may_be_answer},
    state::{Carried, RunningTurn, tool_calls},
    words::{self, Older},
};
use crate::{
    blob::BlobId,
    id::{ExecutionId, PromptId},
    message::{
        AssistantMessage, AssistantPart, Author, Message, Part, StopReason, ToolCall, Usage,
        UserMessage,
    },
    time::Timestamp,
};

/// The least number of steps that keep their outputs, even if they're large.
const STEPS: usize = 2;
/// Longer arguments and outputs are cut, in bytes.
const LONGEST_ARGUMENTS: usize = 2_000;
const LONGEST_OUTPUT: usize = 8_000;
/// Only the newest images stay. Screenshots are large, and servers don't take requests of any size.
const MOST_IMAGES: usize = 8;
const MOST_IMAGE_BYTES: u64 = 10_000_000;
/// The most bytes of a note that isn't recent.
const LONGEST_OLD_NOTE: usize = 500;
/// How many tokens the introduction has, without the summary and the files.
const INTRODUCTION: u64 = 300;

/// What a tool has asked the user, and what they've answered. `None` if the call was about something
/// else, or if nobody has answered. It gets the text of the result.
type Asked<'a> = dyn Fn(&ToolCall, &str) -> Option<(String, String)> + 'a;

/// Puts together the stretch with which an agent can go on. It takes the records of the
/// conversation from the newest to the oldest.
pub struct Adoption<'a> {
    /// The name of the other program.
    from: String,
    model: ModelChoice,
    /// What the shares are of, see [`whole`].
    whole: u64,
    /// The most tokens for everything together.
    most: u64,
    /// See [`Adoption::with_summary`].
    summary: Option<String>,
    /// See [`Adoption::with_files`].
    files: String,
    /// See [`Adoption::with_questions`].
    asked: &'a Asked<'a>,

    /// The newest first.
    pieces: Vec<Piece>,
    /// How many of them are in the part that has everything.
    recent: usize,
    size: u64,
    steps: usize,
    images: usize,
    image_bytes: u64,
    /// See [`Adoption::new`].
    image_size: &'a dyn Fn(&BlobId) -> Option<u64>,
    /// How the calls ended whose reply hasn't come yet.
    ended: HashMap<ExecutionId, CallEnded>,
    titles: HashMap<ExecutionId, String>,
    /// There's no room for anything else than what the user has said.
    is_full: bool,
    /// That, and what it answers, the newest first.
    older: Vec<Arc<Message>>,
    sayings: Sayings,
    /// Answers of the user, and when they came. Their turn begins with a record that is still to come.
    answers: Vec<(Arc<Message>, Timestamp)>,
    is_cut: bool,
}

#[derive(Debug)]
enum Piece {
    Message(Arc<Message>),
    /// What the tools did after one or more replies.
    Done {
        text: String,
        images: Vec<Part>,
    },
}

impl Piece {
    /// `from` is the name of the other program.
    fn into_message(self, from: &str) -> Arc<Message> {
        match self {
            Self::Message(message) => message,
            Self::Done { text, images } => {
                Arc::new(done(words::adopted_calls(from, &text), images))
            }
        }
    }
}

impl<'a> Adoption<'a> {
    /// `from` is the name of the program that has recorded the conversation. `image_size` says how
    /// many bytes an image has, or `None` if it isn't there.
    pub fn new(
        from: impl Into<String>,
        model: ModelChoice,
        limits: &Limits,
        image_size: &'a dyn Fn(&BlobId) -> Option<u64>,
    ) -> Self {
        let whole = whole(&model, limits);
        Self {
            from: from.into(),
            model,
            // The rest is for the system prompt, the tools and the next prompt. A large model could
            // take more, but it's all old, and the first request has to pay for it.
            most: (whole / 10 * 9).min(LARGEST_WHOLE / 10 * 6),
            whole,
            summary: None,
            files: String::new(),
            asked: &|_, _| None,
            pieces: Vec::new(),
            recent: 0,
            size: INTRODUCTION,
            steps: 0,
            images: 0,
            image_bytes: 0,
            image_size,
            ended: HashMap::new(),
            titles: HashMap::new(),
            is_full: false,
            older: Vec::new(),
            sayings: Sayings::default(),
            answers: Vec::new(),
            is_cut: false,
        }
    }

    /// The other program has replaced the older part of the conversation by this summary. The
    /// records before that aren't needed then.
    pub fn with_summary(mut self, summary: &str) -> Self {
        // Nobody writes summaries that long, but it has to fit in any case.
        let longest = usize::try_from(self.most).unwrap_or(usize::MAX);
        let summary = shorten(summary.trim(), longest);
        self.size += message_tokens(&Message::User(words::note(summary.as_str())));
        self.summary = Some(summary);
        self
    }

    /// The other program keeps files with these names in this folder, and they belong to the
    /// conversation. The agent only learns where they are.
    pub fn with_files(mut self, folder: &str, names: &[&str]) -> Self {
        self.files = words::adopted_files(&self.from, folder, names);
        self.size += message_tokens(&Message::User(words::note(self.files.as_str())));
        self
    }

    /// The other program has a tool for questions to the user. `asked` gives the question and the answer
    /// if a call was one of those, and it gets the text of the result.
    pub fn with_questions(mut self, asked: &'a Asked<'a>) -> Self {
        self.asked = asked;
        self
    }

    /// The next older record. All of them are needed, back to the first one, because what the user has
    /// said is never too old. Of everything else, there's as much as fits.
    pub fn add(&mut self, entry: Entry) {
        let is_recent = self.steps < STEPS || self.size < self.whole / 10 * 3;
        if !self.is_full && !is_recent && self.size + self.whole / 10 > self.most {
            self.is_full = true;
            self.is_cut = true;
        }
        if self.is_full {
            return self.add_said(entry);
        }
        let at = entry.at;
        match entry.record {
            Record::CallEnded(ended) => drop(self.ended.insert(ended.call, ended)),
            Record::CallStarted { call, title, .. } => drop(self.titles.insert(call, title)),
            Record::Replied { reply, calls, .. } => self.add_step(&reply, &calls, at, is_recent),
            Record::CutShort { reply, .. } => self.add_step(&reply, &[], at, is_recent),
            Record::TurnStarted {
                turn, mut message, ..
            } => {
                self.limit_images(&mut message.parts, is_recent);
                let message = self.push(Message::User(message));
                self.hear(message, turn, at);
            }
            Record::Noted { mut message, .. } => {
                self.limit_images(&mut message.parts, is_recent);
                if !is_recent {
                    shorten_all(&mut message.parts, LONGEST_OLD_NOTE);
                }
                self.push(Message::User(message));
            }
            Record::TurnEnded { end, .. } => match end {
                TurnEnd::Stopped | TurnEnd::TakenBack => {
                    self.push(Message::User(words::note(words::STOPPED)));
                }
                TurnEnd::Failed(failure) => {
                    let text = words::adopted_failure(&failure.message);
                    self.push(Message::User(words::note(text)));
                }
                // If it's unfinished, there's a note that says why.
                TurnEnd::Completed | TurnEnd::Steered | TurnEnd::Refused | TurnEnd::Unfinished => {}
            },
            // The summary stands for everything before this.
            Record::StretchStarted(_) => self.is_full = true,
            _ => {}
        }
        if is_recent {
            self.recent = self.pieces.len();
        }
    }

    /// The same once there's no room for everything.
    fn add_said(&mut self, Entry { at, record }: Entry) {
        match record {
            Record::CallEnded(ended) => drop(self.ended.insert(ended.call, ended)),
            Record::TurnStarted {
                turn, mut message, ..
            } => {
                // More than this never has room, and people paste megabytes.
                let longest = usize::try_from(self.whole / 5 * 7 / 3).unwrap_or(usize::MAX);
                let command = words::get_said(turn, turn);
                cut_parts(&mut message.parts, longest, Some(&command));
                let message = Arc::new(Message::User(message));
                self.older.push(message.clone());
                self.hear(message, turn, at);
            }
            Record::TurnEnded {
                end: TurnEnd::Stopped,
                ..
            } => {
                let note = Message::User(words::note(words::STOPPED));
                self.older.push(Arc::new(note));
            }
            Record::Replied { reply, calls, .. } => {
                let ended = std::mem::take(&mut self.ended);
                let calls = tool_calls(&reply).zip(calls);
                let answers = calls.filter_map(|(call, id)| self.answer(call, ended.get(&id)?));
                let answers: Vec<_> = answers.collect();
                for (question, answer) in answers.into_iter().rev() {
                    let answer = Arc::new(answer);
                    self.answers.push((answer.clone(), at));
                    self.older.extend([answer, Arc::new(question)]);
                }
                self.add_last_words(&reply);
            }
            Record::CutShort { reply, .. } => self.add_last_words(&reply),
            _ => {}
        }
    }

    /// A turn began with this message, and the answers after it belong to that turn.
    fn hear(&mut self, message: Arc<Message>, turn: PromptId, at: Timestamp) {
        let answers = std::mem::take(&mut self.answers);
        let prompt = Some((message, at)).filter(|(message, _)| is_prompt(message));
        for (message, at) in answers.into_iter().chain(prompt) {
            // They get their numbers once all of them are there.
            let origin = Origin {
                number: 0,
                turn,
                at,
            };
            let saying = Saying {
                place: 0,
                origin,
                missing: None,
            };
            self.sayings.add(&message, saying);
        }
    }

    /// If the user's next prompt is short, it may be the answer to what this reply says.
    fn add_last_words(&mut self, reply: &AssistantMessage) {
        let pieces = self.pieces.iter().rev().filter_map(|piece| match piece {
            Piece::Message(message) => Some(&**message),
            Piece::Done { .. } => None,
        });
        let mut later = self.older.iter().rev().map(|it| &**it).chain(pieces);
        // There may be notes in between.
        let next = later.find(|it| is_prompt(it) || matches!(it, Message::Assistant(_)));
        let is_answer = matches!(next, Some(Message::User(prompt)) if may_be_answer(prompt));
        if let Some(said) = only_said(reply).filter(|_| is_answer) {
            self.older.push(Arc::new(said));
        }
    }

    /// What a call has asked the user, and the answer. For this agent, it's as if it had asked that
    /// itself.
    fn answer(&self, call: &ToolCall, ended: &CallEnded) -> Option<(Message, Message)> {
        let Some(Part::Text(result)) = ended.parts.first() else {
            return None;
        };
        let (question, answer) = (self.asked)(call, result)?;
        let answer = UserMessage {
            author: Author::User,
            parts: vec![Part::Text(answer)],
        };
        let question = words::note(words::asked(&question));
        Some((Message::User(question), Message::User(answer)))
    }

    /// The stretch to save. `turn` is the one that it belongs to, whose [end](Record::TurnEnded)
    /// has to follow.
    pub fn finish(mut self, turn: Option<(PromptId, Timestamp)>) -> Stretch {
        let older = self.take_older();
        let pieces = std::mem::take(&mut self.pieces).into_iter().rev();
        let recent = pieces.map(|piece| piece.into_message(&self.from));
        let mut recent: Vec<_> = recent.collect();
        self.sayings.count(older.iter().chain(&recent));
        keep_question(&older, &mut recent);

        let said = self.said_in(&older);
        let has_newer = recent.iter().any(|message| is_prompt(message));
        let older = Older::new(!said.is_empty(), has_newer);
        let summary = self.summary.as_deref();
        let about = words::adopted(&self.from, summary, self.is_cut, older, &self.files);
        let about = Arc::new(Message::User(words::note(about)));
        let others = message_tokens(&about) + tokens(&recent);
        let free = self.most.saturating_sub(others);
        let said = said.fit_into_stretch(self.whole, free);
        let mut history = said.into_history(&mut self.sayings);
        let summary_at = summary.map(|_| history.len());
        history.push(about);
        history.extend(recent);
        let sayings = self.sayings.in_history(&history);
        let history = cut(history, &self.sayings, self.most);
        let mut carried = Carried::new(self.model);
        carried.turn = turn.map(|(id, started)| RunningTurn {
            id,
            started,
            stop: None,
            goes_on: false,
            is_taken_back: false,
            work: None,
            by: Vec::new(),
            older: Vec::new(),
            later: Vec::new(),
            answers: Vec::new(),
        });
        Stretch {
            // Clients don't show this one. The next request starts another one, which has the
            // instructions and the tools of the agent.
            why: StretchReason::First,
            system: "".into(),
            trust: Trust::new(),
            tools: Arc::from([]),
            history,
            cleared: 0,
            cleared_images: 0,
            cleared_recordings: 0,
            summary: None,
            summary_at,
            against: Vec::new(),
            sayings,
            short_cache: false,
            carried,
        }
    }

    /// What was before the part that's still there, the oldest first. The oldest steps make room for
    /// what the user has said, but the part that has everything doesn't.
    fn take_older(&mut self) -> Vec<Arc<Message>> {
        let mut older = std::mem::take(&mut self.older);
        older.reverse();
        let mut needed = self.said_in(&older).tokens_without_long_ones();
        while self.size + needed.min(self.whole / 5) > self.most
            && self.pieces.len() > self.recent
            && let Some(piece) = self.pieces.pop()
        {
            let message = piece.into_message(&self.from);
            self.size = self.size.saturating_sub(message_tokens(&message));
            self.is_cut = true;
            let said = self.said_in(std::slice::from_ref(&message));
            needed += said.tokens_without_long_ones();
            older.push(message);
        }
        older
    }

    fn said_in(&self, history: &[Arc<Message>]) -> Said {
        Said::in_history(history, &[], &self.sayings, words::cleared)
    }

    fn push(&mut self, message: Message) -> Arc<Message> {
        let message = Arc::new(message);
        self.size += message_tokens(&message);
        self.pieces.push(Piece::Message(message.clone()));
        message
    }

    /// A reply, and before it in this order, what its calls did.
    fn add_step(
        &mut self,
        reply: &AssistantMessage,
        calls: &[ExecutionId],
        at: Timestamp,
        is_recent: bool,
    ) {
        self.steps += 1;
        let (mut text, mut images) = (String::new(), Vec::new());
        let mut answers = Vec::new();
        for (call, id) in tool_calls(reply).zip(calls) {
            let ended = self.ended.remove(id);
            let title = self.titles.remove(id);
            let title = title.unwrap_or_else(|| call.name.clone());
            let answer = ended.as_ref().and_then(|ended| self.answer(call, ended));
            if let Some(answer) = answer {
                answers.push(answer);
                continue;
            }
            if !is_recent {
                text += &words::adopted_old_call(&title, ended.as_ref().is_none_or(is_failure));
                continue;
            }
            let mut parts = ended
                .as_ref()
                .map_or(Vec::new(), |ended| ended.parts.clone());
            self.limit_images(&mut parts, true);
            text += &describe(call, &title, &parts, ended.as_ref());
            images.extend(parts.into_iter().filter(|part| part.blob().is_some()));
        }
        for (question, answer) in answers.into_iter().rev() {
            let answer = self.push(answer);
            self.answers.push((answer, at));
            self.push(question);
        }
        if !text.is_empty() {
            self.push_done(text, images);
        }
        if let Some(said) = only_said(reply) {
            self.push(said);
        }
    }

    /// If the reply after these calls said nothing, its calls and these ones share a note.
    fn push_done(&mut self, mut text: String, mut images: Vec<Part>) {
        if let Some(Piece::Done {
            text: later,
            images: later_images,
        }) = self.pieces.last_mut()
        {
            self.size += message_tokens(&done(text.clone(), images.clone()));
            text.push_str(later);
            *later = text;
            images.append(later_images);
            *later_images = images;
        } else {
            let whole = words::adopted_calls(&self.from, &text);
            self.size += message_tokens(&done(whole, images.clone()));
            self.pieces.push(Piece::Done { text, images });
        }
    }

    /// Keeps the newest images and recordings. The last one of a message is the newest.
    fn limit_images(&mut self, parts: &mut [Part], is_recent: bool) {
        for part in parts.iter_mut().rev() {
            let Some(blob) = part.blob() else {
                continue;
            };
            let may_stay = is_recent && self.images < MOST_IMAGES;
            let size = may_stay.then(|| (self.image_size)(blob)).flatten();
            match size.map(|size| self.image_bytes + size) {
                Some(bytes) if bytes <= MOST_IMAGE_BYTES => {
                    self.images += 1;
                    self.image_bytes = bytes;
                }
                _ => *part = Part::Text(words::cleared(part).unwrap_or_default()),
            }
        }
    }
}

/// A reply without its calls and its thinking. `None` if there's nothing else.
fn only_said(reply: &AssistantMessage) -> Option<Message> {
    let says = |part: &&AssistantPart| match part {
        AssistantPart::Text(text) => !text.trim().is_empty(),
        _ => false,
    };
    let parts: Vec<_> = reply.parts.iter().filter(says).cloned().collect();
    (!parts.is_empty()).then(|| {
        Message::Assistant(AssistantMessage {
            model: reply.model.clone(),
            parts,
            native: None,
            stop: StopReason::EndTurn,
            usage: None,
        })
    })
}

fn done(text: String, images: Vec<Part>) -> Message {
    let mut note = words::note(text);
    note.parts.extend(images);
    Message::User(note)
}

fn describe(call: &ToolCall, title: &str, parts: &[Part], ended: Option<&CallEnded>) -> String {
    let arguments = shorten(&call.arguments, LONGEST_ARGUMENTS);
    let mut output = String::new();
    for part in parts {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output += words::adopted_part(part);
    }
    let output = shorten(output.trim_end(), LONGEST_OUTPUT);
    let has_failed = match ended {
        // It has no result, and what's there instead says why.
        Some(ended) if ended.end == CallEnd::Unfinished => None,
        Some(ended) => Some(ended.is_error),
        None => Some(true),
    };
    words::adopted_call(title, &call.name, &arguments, &output, has_failed)
}

fn is_failure(ended: &CallEnded) -> bool {
    ended.is_error || !matches!(ended.end, CallEnd::Finished)
}

fn shorten_all(parts: &mut [Part], longest: usize) {
    for part in parts {
        if let Part::Text(text) = part {
            *text = shorten(text, longest);
        }
    }
}

impl Stretch {
    /// What another program has recorded when its own conversation became too long. It says that
    /// from here on, its model only got this summary of everything older.
    pub fn summarised_elsewhere(summary: String, usage: Usage, model: ModelChoice) -> Self {
        Self {
            why: StretchReason::Full,
            system: "".into(),
            trust: Trust::new(),
            tools: Arc::from([]),
            history: vec![Arc::new(Message::User(words::note(summary)))],
            cleared: 0,
            cleared_images: 0,
            cleared_recordings: 0,
            summary: Some(usage),
            summary_at: Some(0),
            against: Vec::new(),
            sayings: Vec::new(),
            short_cache: false,
            carried: Carried::new(model),
        }
    }

    /// The summary that this stretch starts with, if there's one.
    pub fn summary_text(&self) -> Option<&str> {
        let message = self.history.get(self.summary_at?)?;
        match &**message {
            Message::User(UserMessage { parts, .. }) => match parts.first() {
                Some(Part::Text(text)) => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    /// How many tokens its history has, by our own estimate.
    pub fn size(&self) -> u64 {
        tokens(&self.history)
    }
}
