//! What a model gets when an agent goes on with a conversation that another program has recorded.
//!
//! The calls in there are of tools that this agent doesn't have. A model that sees such calls would
//! make more of them. So it only gets notes that say what was done. What the user and the model have
//! said stays as it was.
//!
//! The most recent part has everything, with the same share as in any other
//! [fresh stretch](super::context). What's older comes without the outputs of the tools. What's older
//! still is replaced by a summary, if the other program has written one, and by the user's own
//! prompts. If the result is large, the agent writes a summary of its own soon after it goes on.

use std::{collections::HashMap, ops::ControlFlow, sync::Arc};

use super::{
    Limits,
    context::{LARGEST_WHOLE, cut, message_tokens, prompts, shorten, tokens, whole},
    input::ModelChoice,
    record::{CallEnd, CallEnded, Entry, Record, Stretch, StretchReason, TurnEnd},
    state::{Carried, RunningTurn, tool_calls},
    words,
};
use crate::{
    blob::BlobId,
    id::{ExecutionId, PromptId},
    message::{
        AssistantMessage, AssistantPart, Message, Part, StopReason, ToolCall, Usage, UserMessage,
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

/// Puts together the stretch with which an agent can go on. It takes the records of the
/// conversation from the newest to the oldest, as many as fit.
pub struct Adoption<'a> {
    /// The name of the other program.
    from: String,
    model: ModelChoice,
    /// The most tokens for everything together, and for the part that has everything.
    most: u64,
    most_recent: u64,
    most_prompts: u64,
    /// See [`Adoption::with_summary`].
    summary: Option<String>,
    /// See [`Adoption::with_files`].
    files: String,

    /// The newest first.
    pieces: Vec<Piece>,
    size: u64,
    steps: usize,
    images: usize,
    image_bytes: u64,
    /// See [`Adoption::new`].
    image_size: &'a dyn Fn(&BlobId) -> Option<u64>,
    /// How the calls ended whose reply hasn't come yet.
    ended: HashMap<ExecutionId, CallEnded>,
    titles: HashMap<ExecutionId, String>,
    /// The user's prompts from before all of that, the newest first.
    prompts: Vec<Arc<Message>>,
    prompts_size: u64,
    is_cut: bool,
}

#[derive(Debug)]
enum Piece {
    Message(Message),
    /// What the tools did after one or more replies.
    Done {
        text: String,
        images: Vec<Part>,
    },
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
            most_recent: whole / 10 * 3,
            most_prompts: whole / 10,
            summary: None,
            files: String::new(),
            pieces: Vec::new(),
            size: INTRODUCTION,
            steps: 0,
            images: 0,
            image_bytes: 0,
            image_size,
            ended: HashMap::new(),
            titles: HashMap::new(),
            prompts: Vec::new(),
            prompts_size: 0,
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

    /// The next older record. Breaks if there's no room for more. Then only the
    /// [prompts](Adoption::add_older_prompt) from before are missing.
    pub fn add(&mut self, entry: Entry) -> ControlFlow<()> {
        let is_recent = self.steps < STEPS || self.size < self.most_recent;
        if !is_recent && self.size + self.most_prompts > self.most {
            self.is_cut = true;
            return ControlFlow::Break(());
        }
        match entry.record {
            Record::CallEnded(ended) => drop(self.ended.insert(ended.call, ended)),
            Record::CallStarted { call, title, .. } => drop(self.titles.insert(call, title)),
            Record::Replied { reply, calls, .. } => self.add_step(&reply, &calls, is_recent),
            Record::CutShort { reply, .. } => self.add_step(&reply, &[], is_recent),
            Record::TurnStarted { mut message, .. } => {
                self.limit_images(&mut message.parts, is_recent);
                self.push(Message::User(message));
            }
            Record::Noted { mut message, .. } => {
                self.limit_images(&mut message.parts, is_recent);
                if !is_recent {
                    shorten_all(&mut message.parts, LONGEST_OLD_NOTE);
                }
                self.push(Message::User(message));
            }
            Record::TurnEnded { end, .. } => match end {
                TurnEnd::Stopped => self.push(Message::User(words::note(words::STOPPED))),
                TurnEnd::Failed(failure) => {
                    let text = words::adopted_failure(&failure.message);
                    self.push(Message::User(words::note(text)));
                }
                // If it's unfinished, there's a note that says why.
                TurnEnd::Completed | TurnEnd::Steered | TurnEnd::Refused | TurnEnd::Unfinished => {}
            },
            _ => {}
        }
        ControlFlow::Continue(())
    }

    /// The next older prompt from before all records that were added. Breaks if there's no room for
    /// more.
    pub fn add_older_prompt(&mut self, message: UserMessage) -> ControlFlow<()> {
        let message = Arc::new(Message::User(message));
        self.prompts_size += message_tokens(&message);
        self.prompts.push(message);
        if self.prompts_size > self.most_prompts {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    /// The stretch to save. `turn` is the one that it belongs to, whose [end](Record::TurnEnded)
    /// has to follow.
    pub fn finish(mut self, turn: Option<(PromptId, Timestamp)>) -> Stretch {
        self.prompts.reverse();
        let mut history = prompts(&self.prompts, self.most_prompts);
        let summary = self.summary.as_deref();
        let is_cut = self.is_cut;
        let has_prompts = !history.is_empty();
        let about = words::adopted(&self.from, summary, is_cut, has_prompts, &self.files);
        let summary_at = summary.map(|_| history.len());
        history.push(Arc::new(Message::User(words::note(about))));

        let pieces = std::mem::take(&mut self.pieces).into_iter().rev();
        history.extend(pieces.map(|piece| {
            Arc::new(match piece {
                Piece::Message(message) => message,
                Piece::Done { text, images } => {
                    done(words::adopted_calls(&self.from, &text), images)
                }
            })
        }));
        let history = cut(history, self.most);
        let mut carried = Carried::new(self.model);
        carried.turn = turn.map(|(id, started)| RunningTurn {
            id,
            started,
            stop: None,
            by: Vec::new(),
        });
        Stretch {
            // Clients don't show this one. The next request starts another one, which has the
            // instructions and the tools of the agent.
            why: StretchReason::First,
            system: "".into(),
            tools: Arc::from([]),
            history,
            cleared: 0,
            cleared_images: 0,
            summary: None,
            summary_at,
            carried,
        }
    }

    fn push(&mut self, message: Message) {
        self.size += message_tokens(&message);
        self.pieces.push(Piece::Message(message));
    }

    /// A reply, and before it in this order, what its calls did.
    fn add_step(&mut self, reply: &AssistantMessage, calls: &[ExecutionId], is_recent: bool) {
        self.steps += 1;
        let (mut text, mut images) = (String::new(), Vec::new());
        for (call, id) in tool_calls(reply).zip(calls) {
            let ended = self.ended.remove(id);
            let title = self.titles.remove(id);
            let title = title.unwrap_or_else(|| call.name.clone());
            if !is_recent {
                text += &words::adopted_old_call(&title, ended.as_ref().is_none_or(is_failure));
                continue;
            }
            let mut parts = ended
                .as_ref()
                .map_or(Vec::new(), |ended| ended.parts.clone());
            self.limit_images(&mut parts, true);
            text += &describe(call, &title, &parts, ended.as_ref());
            let is_image = |part: &Part| matches!(part, Part::Image { .. });
            images.extend(parts.into_iter().filter(is_image));
        }
        if !text.is_empty() {
            self.push_done(text, images);
        }

        let says = |part: &AssistantPart| match part {
            AssistantPart::Text(text) => !text.trim().is_empty(),
            _ => false,
        };
        let parts: Vec<_> = reply.parts.iter().filter(|it| says(it)).cloned().collect();
        if !parts.is_empty() {
            self.push(Message::Assistant(AssistantMessage {
                model: reply.model.clone(),
                parts,
                native: None,
                stop: StopReason::EndTurn,
                usage: None,
            }));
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

    /// Keeps the newest images. The last one of a message is the newest.
    fn limit_images(&mut self, parts: &mut [Part], is_recent: bool) {
        for part in parts.iter_mut().rev() {
            let Part::Image { blob, .. } = part else {
                continue;
            };
            let may_stay = is_recent && self.images < MOST_IMAGES;
            let size = may_stay.then(|| (self.image_size)(blob)).flatten();
            match size.map(|size| self.image_bytes + size) {
                Some(bytes) if bytes <= MOST_IMAGE_BYTES => {
                    self.images += 1;
                    self.image_bytes = bytes;
                }
                _ => *part = Part::Text(words::IMAGE_CLEARED.into()),
            }
        }
    }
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
        output += match part {
            Part::Text(text) => text,
            Part::Image { .. } => words::ADOPTED_IMAGE,
        };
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
            tools: Arc::from([]),
            history: vec![Arc::new(Message::User(words::note(summary)))],
            cleared: 0,
            cleared_images: 0,
            summary: Some(usage),
            summary_at: Some(0),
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
