//! Shows turns as text, all at once or while they happen.

use std::borrow::Cow;

use ahp_types::state::{
    ChatState, Message, MessageKind, ResponsePart, ToolCallCancellationReason, ToolCallState,
    ToolInput, ToolResultContent, Turn, TurnState,
};
use sepulkit_link::{
    changes::Summary,
    extension::{self, CallEnding, CallExtra, NoteExtra, ThrownAway},
};
use sepulkit_text::{safe, tricks};
use serde_json::{Map, Value};

use crate::{
    changes, images,
    link::{is_word, program},
    work::short_id,
};

/// How long a call may take before it's worth saying that it has ended.
const QUICK: i64 = 2_000;

/// How many characters of a call's title are shown on a line after the call was shown.
const SHORT_TITLE: usize = 60;

/// How many more lines of a command are shown after the first one.
const COMMAND_LINES: usize = 6;

/// How many lines of a failed call's output are shown.
const OUTPUT_LINES: usize = 5;

/// How much of a call is shown when the agent asks for approval. The user can ask for the rest.
const QUESTION_LINES: usize = 30;
const QUESTION_WIDTH: usize = 400;

/// The argument that a shell reads. For it, some characters mean more than what they look like.
const COMMAND: &str = "command";

/// Where the text goes.
pub trait Screen {
    /// What the model says. It may come in pieces, and a piece can end anywhere.
    fn say(&mut self, piece: &str);
    /// A line about what's going on.
    fn note(&mut self, line: &str);
    /// The same, if it only matters to somebody who's watching.
    fn aside(&mut self, line: &str) {
        self.note(line);
    }
    /// The user's own words, which have started this turn, and what they've attached, in lines.
    fn prompt(&mut self, turn: &str, text: &str, attached: &[String]);
    /// The command that shows everything about the open question.
    fn whole_question(&self) -> String {
        format!("`{} question`", program())
    }
}

/// Shows a chat as it goes on. It only looks at the state, so it doesn't matter whether that came
/// in small steps, or all at once after a lost connection.
#[derive(Default)]
pub struct Progress {
    /// Nothing else is shown than this turn.
    only: Option<String>,
    /// The turn that was shown last.
    turn: String,
    /// There was no turn yet when this began, so all of them are new.
    saw_start: bool,
    /// How much of it was shown already.
    parts: Vec<Shown>,
    /// How it had ended then. A failed turn can go on.
    end: Option<TurnState>,
    /// The text that may still go on, and what has to come after it.
    in_text: Option<(String, &'static str)>,
    activity: Option<String>,
    /// The call whose lines were shown last, if nothing has come after them.
    last_call: Option<String>,
    /// The call that the last question was about.
    asked: Option<String>,
    /// The last turn has ended, but the host is still looking at what has changed in it.
    looking: Option<Summary>,
}

#[derive(Clone, Debug, PartialEq)]
struct Shown {
    id: String,
    /// The bytes of a text, or how far a call was.
    amount: usize,
}

/// A turn that has ended or not.
struct View<'a> {
    id: &'a str,
    prompt: &'a Message,
    parts: &'a [ResponsePart],
    end: Option<TurnState>,
}

impl<'a> View<'a> {
    fn of(turn: &'a Turn) -> Self {
        Self {
            id: &turn.id,
            prompt: &turn.message,
            parts: &turn.response_parts,
            end: Some(turn.state),
        }
    }
}

impl Progress {
    /// Only this turn matters, and what the agent asks, because it waits for an answer.
    pub fn of(turn: &str) -> Self {
        Self {
            only: Some(turn.to_owned()),
            ..Self::default()
        }
    }

    /// From now on, this turn matters instead.
    pub fn go_on_with(&mut self, turn: &str) {
        if let Some(only) = &mut self.only {
            turn.clone_into(only);
        }
    }

    /// Everything up to here is known, so only what follows is shown.
    pub fn skip(&mut self, chat: &ChatState) {
        self.saw_start = chat.turns.is_empty() && chat.active_turn.is_none();
        self.follow(chat, &mut Nowhere);
        self.asked = None;
        self.looking = None;
    }

    /// Whoever takes this has to [say](Progress::add) what the host finds out.
    pub fn take_looking(&mut self) -> Option<Summary> {
        self.looking.take()
    }

    /// Shows something that belongs to an earlier turn, or to the last one.
    pub fn add(&mut self, note: &str, screen: &mut dyn Screen) {
        self.end_text(screen);
        self.last_call = None;
        screen.note(note);
    }

    /// The turn that was shown last wasn't complete, but now it is. What was missing isn't shown
    /// any more, because everything else would have to come again after it.
    pub fn complete(&mut self, chat: &ChatState) {
        if let Some(turn) = chat.turns.iter().find(|turn| turn.id == self.turn) {
            self.show(&View::of(turn), &mut Nowhere);
        }
    }

    /// Shows the open question once more, because something else has come after it.
    pub fn ask_again(&mut self) {
        self.asked = None;
    }

    /// Something else was shown, so what comes next has to say which call it's about.
    pub fn other_output_was_shown(&mut self) {
        self.last_call = None;
    }

    /// Shows what's new.
    pub fn follow(&mut self, chat: &ChatState, screen: &mut dyn Screen) {
        let ended = chat.turns.iter().map(View::of);
        let active = chat.active_turn.iter().map(|turn| View {
            id: &turn.id,
            prompt: &turn.message,
            parts: &turn.response_parts,
            end: None,
        });
        let turns: Vec<View> = ended.chain(active).collect();
        let find = |id: &str| turns.iter().rposition(|turn| turn.id == id);
        let new = match &self.only {
            Some(only) => find(only).map_or(&[][..], |at| &turns[at..=at]),
            None => match find(&self.turn) {
                // It may have gone on before it ended.
                Some(known) => &turns[known..],
                // The first one that's shown is the latest.
                None if self.turn.is_empty() && !self.saw_start => {
                    &turns[turns.len().saturating_sub(1)..]
                }
                None => &turns[..],
            },
        };
        for turn in new {
            self.show(turn, screen);
        }
        let is_shown = new.last().is_some_and(|turn| turn.end.is_none());
        if is_shown && chat.activity != self.activity {
            self.activity.clone_from(&chat.activity);
            if let Some(activity) = &chat.activity {
                self.end_text(screen);
                self.last_call = None;
                screen.note(activity);
            }
        }
        if let Some(question) = question(chat)
            && question.input != Input::Coming
            && self.asked.as_ref() != Some(&question.call)
        {
            self.end_text(screen);
            self.last_call = None;
            let (lines, is_all) = question.describe();
            lines.iter().for_each(|line| screen.note(line));
            if !is_all {
                let whole = screen.whole_question();
                screen.note(&format!("  This isn't all of it. {whole} shows the rest."));
            }
            let reason = question.describe_reason();
            reason.iter().for_each(|line| screen.note(line));
            self.asked = Some(question.call);
        }
    }

    fn show(&mut self, turn: &View, screen: &mut dyn Screen) {
        if self.turn != turn.id {
            self.end_text(screen);
            self.last_call = None;
            self.turn = turn.id.to_owned();
            self.parts.clear();
            self.end = None;
            match turn.prompt.origin.kind {
                MessageKind::SystemNotification => screen.note(&shortened(&turn.prompt.text)),
                _ => {
                    let attached = images::describe_attached(turn.prompt);
                    screen.prompt(turn.id, &turn.prompt.text, &attached);
                }
            }
        }
        let parts = turn.parts;
        let ids: Vec<String> = parts.iter().enumerate().map(part_id).collect();
        let same = self.parts.iter().zip(&ids);
        let same = same.take_while(|(shown, id)| shown.id == **id).count();
        if same < self.parts.len() {
            self.end_text(screen);
            self.last_call = None;
            screen.note("The reply broke off. The model starts again.");
            self.parts.truncate(same);
        }
        for (index, (part, id)) in parts.iter().zip(ids).enumerate() {
            if index == self.parts.len() {
                self.parts.push(Shown { id, amount: 0 });
            }
            let is_last = index + 1 == parts.len() && turn.end.is_none();
            let before = self.parts[index].amount;
            self.parts[index].amount = self.show_part(part, before, is_last, screen);
        }
        if turn.end.is_some() {
            self.end_text(screen);
        }
        // If nobody has stopped it, the note above says what's behind that.
        let is_unfinished = last_note(parts) == Some(NoteExtra::Unfinished);
        if turn.end == Some(TurnState::Cancelled) && self.end != turn.end && !is_unfinished {
            self.last_call = None;
            screen.note("Stopped.");
        }
        self.end = turn.end;
    }

    /// Returns how much was shown now.
    fn show_part(
        &mut self,
        part: &ResponsePart,
        before: usize,
        is_last: bool,
        screen: &mut dyn Screen,
    ) -> usize {
        match part {
            ResponsePart::Markdown(text) => {
                let new = text.content.get(before..).unwrap_or_default();
                if !new.is_empty() {
                    self.last_call = None;
                    screen.say(new);
                    self.in_text = Some((text.id.clone(), gap(&text.content)));
                }
                if !is_last && self.in_text.as_ref().is_some_and(|(id, _)| *id == text.id) {
                    self.end_text(screen);
                }
                text.content.len()
            }
            ResponsePart::ToolCall(call) => {
                let stage = Stage::of(&call.tool_call);
                if before < stage as usize {
                    self.end_text(screen);
                    let is_new = before < Stage::Known as usize;
                    describe(&call.tool_call, stage, is_new, &mut self.last_call, screen);
                    for line in images::describe(part) {
                        screen.note(&format!("  {line}"));
                    }
                }
                stage as usize
            }
            ResponsePart::ContentRef(_) if before == 0 => {
                self.end_text(screen);
                self.last_call = None;
                let lines = images::describe(part);
                lines.iter().for_each(|line| screen.note(line));
                1
            }
            ResponsePart::SystemNotification(note) if before == 0 => {
                if let Some(summary) = changes::summary_in(part) {
                    // There can be several if the turn went on after a failure. Then only the last one counts.
                    self.looking = Some(summary).filter(|summary| summary.is_looking);
                    if self.looking.is_some() {
                        return 1;
                    }
                }
                self.end_text(screen);
                self.last_call = None;
                // It's long, and only the model needs it.
                let is_news = extension::from_meta(note.meta.as_ref()) == Some(NoteExtra::News);
                screen.note(&match is_news {
                    true => "The agent got to know what's new about extensions.".into(),
                    false => shortened(note.content.as_text()),
                });
                1
            }
            ResponsePart::Error(error) if before == 0 => {
                self.end_text(screen);
                self.last_call = None;
                screen.note(&format!("The turn has failed: {}", error.error.message));
                1
            }
            // How long it has thought is only known at the end.
            ResponsePart::Reasoning(thinking) if before == 0 => match thinking.duration {
                Some(time) if time >= QUICK => {
                    self.end_text(screen);
                    self.last_call = None;
                    screen.aside(&format!("Thought for {}.", duration(time)));
                    1
                }
                _ => 0,
            },
            _ => before,
        }
    }

    fn end_text(&mut self, screen: &mut dyn Screen) {
        if let Some((_, gap)) = self.in_text.take()
            && !gap.is_empty()
        {
            screen.say(gap);
        }
    }
}

/// What the agent got to know from Sepulkit. If that's the end of a command, it has the last lines that
/// the command has written, and the first and the last of those are enough for people.
fn shortened(note: &str) -> Cow<'_, str> {
    const FIRST: usize = 2;
    const LAST: usize = 4;
    let lines: Vec<&str> = note.lines().collect();
    if lines.len() <= FIRST + LAST + 1 {
        return note.into();
    }
    let (first, last) = (&lines[..FIRST], &lines[lines.len() - LAST..]);
    format!("{}\n…\n{}", first.join("\n"), last.join("\n")).into()
}

/// What's missing after this text to have an empty line there. Where a picture divides a text, there
/// already is one.
pub fn gap(text: &str) -> &'static str {
    let end = &text[text.trim_end().len()..];
    match end.matches('\n').count() {
        0 => "\n\n",
        1 => "\n",
        _ => "",
    }
}

struct Nowhere;

impl Screen for Nowhere {
    fn say(&mut self, _: &str) {}
    fn note(&mut self, _: &str) {}
    fn prompt(&mut self, _: &str, _: &str, _: &[String]) {}
}

/// Shows a turn from start to end.
pub fn show_turn(turn: &Turn, screen: &mut dyn Screen) {
    let chat = |turns: Vec<Turn>| {
        let mut chat = serde_json::from_value::<ChatState>(serde_json::json!({
            "resource": "",
            "title": "",
            "status": 1,
            "modifiedAt": "",
            "turns": [],
        }))
        .expect("it's a chat");
        chat.turns = turns;
        chat
    };
    let mut progress = Progress::default();
    progress.follow(&chat(vec![turn.clone()]), screen);
    if let Some(looking) = progress.take_looking() {
        progress.add(&looking.text(), screen);
    }
}

fn part_id((index, part): (usize, &ResponsePart)) -> String {
    match part {
        ResponsePart::Markdown(part) => part.id.clone(),
        ResponsePart::Reasoning(part) => part.id.clone(),
        ResponsePart::ToolCall(part) => call_id(&part.tool_call).to_owned(),
        _ => index.to_string(),
    }
}

pub fn call_id(call: &ToolCallState) -> &str {
    match call {
        ToolCallState::Streaming(call) => &call.tool_call_id,
        ToolCallState::PendingConfirmation(call) => &call.tool_call_id,
        ToolCallState::Running(call) => &call.tool_call_id,
        ToolCallState::AuthRequired(call) => &call.tool_call_id,
        ToolCallState::PendingResultConfirmation(call) => &call.tool_call_id,
        ToolCallState::Completed(call) => &call.tool_call_id,
        ToolCallState::Cancelled(call) => &call.tool_call_id,
        ToolCallState::Unknown(_) => "",
    }
}

/// Whether the user has steered the agent in this turn, so that its work goes on in the next one.
pub fn was_steered(turn: &Turn) -> bool {
    last_note(&turn.response_parts) == Some(NoteExtra::Steered)
}

/// What a turn ends with, if that's a note. What has come of it doesn't count.
fn last_note(parts: &[ResponsePart]) -> Option<NoteExtra> {
    let mut notes = parts.iter().rev().map(|part| match part {
        ResponsePart::SystemNotification(note) => extension::from_meta(note.meta.as_ref()),
        _ => None,
    });
    notes.find(|note| !matches!(note, Some(NoteExtra::Changes(_))))?
}

/// A call that waits for the user.
pub struct Question {
    pub turn: String,
    pub call: String,
    pub title: String,
    pub input: Input,
    /// What's different in the code of an extension that the agent wants to publish.
    pub diff: Option<String>,
    pub reason: String,
}

/// The arguments of a call.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// As JSON.
    Known(String),
    /// They're so long that they have to be loaded first.
    Coming,
    /// The host can't show them.
    Hidden,
}

impl Question {
    /// All lines that say what the call would do.
    pub fn describe_all(&self) -> Vec<String> {
        let mut lines = vec![format!("? {}", self.title)];
        match &self.input {
            Input::Known(input) => describe_input(input, &mut lines),
            Input::Coming => lines.push("  What exactly it would do is still loading.".into()),
            Input::Hidden => lines.push("  The host can't show what exactly it would do.".into()),
        }
        if let Some(diff) = &self.diff {
            lines.push("  What's different in the code:".into());
            lines.extend(diff.lines().map(|line| format!("    {line}")));
        }
        lines
    }

    /// Why the user has to approve it.
    pub fn describe_reason(&self) -> Vec<String> {
        let mut reasons = self.reason.lines();
        let first = reasons.next().unwrap_or_default();
        let first = match self.reason.contains('\n') {
            true => format!("  Needs your approval.\n    {first}"),
            false => format!("  Needs your approval. {first}"),
        };
        let first = first.lines().map(str::to_owned);
        first
            .chain(reasons.map(|reason| format!("    {reason}")))
            .collect()
    }

    /// The same, but not too much of it. Also returns whether that's all.
    fn describe(&self) -> (Vec<String>, bool) {
        let mut lines = self.describe_all();
        let mut is_all = lines.len() <= QUESTION_LINES;
        lines.truncate(QUESTION_LINES);
        for line in &mut lines {
            if let Some((end, _)) = line.char_indices().nth(QUESTION_WIDTH) {
                line.truncate(end);
                line.push('…');
                is_all = false;
            }
        }
        (lines, is_all)
    }
}

/// It hides as little as the window does. What the user could miss comes first, because there may be
/// more lines than anyone reads.
fn describe_input(input: &str, lines: &mut Vec<String>) {
    let mut warn = |texts: &[&str], command: Option<&str>| {
        let warnings = tricks::find(texts, command, "this");
        lines.extend(warnings.iter().map(|warning| format!("  ! {warning}")));
    };
    let Ok(arguments) = serde_json::from_str::<Map<String, Value>>(input) else {
        warn(&[input], None);
        let shown = safe::code(input);
        return lines.extend(shown.lines().map(|line| format!("  {line}")));
    };
    let mut texts = Vec::new();
    collect_texts(&arguments, &mut texts);
    let texts: Vec<&str> = texts.iter().map(|text| &**text).collect();
    warn(&texts, arguments.get(COMMAND).and_then(Value::as_str));
    describe_fields(&arguments, "  ", lines);
}

/// What a call was, as far as its title doesn't say it. The one of a command only has its first line.
pub fn describe_rest(title: &str, input: &str) -> Vec<String> {
    let mut lines = Vec::new();
    match serde_json::from_str::<Map<String, Value>>(input) {
        Ok(mut arguments) => {
            let is_said = |name: &str, value: &Value| {
                let text = value.as_str().filter(|_| [COMMAND, "path"].contains(&name));
                text.is_some_and(|text| title.contains(text.trim()))
            };
            arguments.retain(|name, value| !is_said(name, value));
            describe_fields(&arguments, "", &mut lines);
        }
        // It never ran, and this is why.
        Err(_) => lines.extend(safe::code(input).lines().map(str::to_owned)),
    }
    lines
}

/// All names and values, also those of the objects in a list.
fn collect_texts<'a>(fields: &'a Map<String, Value>, texts: &mut Vec<Cow<'a, str>>) {
    for (name, value) in fields {
        texts.push(Cow::Borrowed(name));
        match objects(value) {
            Some(items) => items.iter().for_each(|item| collect_texts(item, texts)),
            None => texts.push(as_text(value)),
        }
    }
}

fn as_text(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        value => Cow::Owned(value.to_string()),
    }
}

/// What's in a list, if that's objects, such as the changes of an `edit`.
fn objects(value: &Value) -> Option<Vec<&Map<String, Value>>> {
    let items = value.as_array()?.iter().map(Value::as_object);
    let items: Vec<_> = items.collect::<Option<_>>()?;
    (!items.is_empty()).then_some(items)
}

fn describe_fields(fields: &Map<String, Value>, indent: &str, lines: &mut Vec<String>) {
    for (name, value) in fields {
        let is_command = name == COMMAND;
        // With a line break in it, a name could look like something else.
        let name = safe::code(name).replace('\n', " ");
        if let Some(items) = objects(value) {
            for (number, item) in (1..).zip(&items) {
                lines.push(format!("{indent}{name}, {number} of {}:", items.len()));
                describe_fields(item, &format!("{indent}  "), lines);
            }
            continue;
        }
        let text = as_text(value);
        let text = match is_command {
            true => safe::command(&text),
            false => safe::code(&text),
        };
        match text.trim_end().contains('\n') {
            true => {
                lines.push(format!("{indent}{name}:"));
                lines.extend(text.lines().map(|line| format!("{indent}  {line}")));
            }
            false => lines.push(format!("{indent}{name}: {}", text.trim_end())),
        }
    }
}

/// What the agent asks at the moment. If there are several questions, it's the first.
pub fn question(chat: &ChatState) -> Option<Question> {
    let turn = chat.active_turn.as_ref()?;
    let call = turn.response_parts.iter().find_map(|part| match part {
        ResponsePart::ToolCall(part) => match &part.tool_call {
            ToolCallState::PendingConfirmation(call) => Some(call),
            _ => None,
        },
        _ => None,
    })?;
    let reason = call.confirmation_title.as_ref();
    let reason = reason.map(|reason| reason.as_text()).unwrap_or_default();
    let extra: Option<CallExtra> = extension::from_meta(call.meta.as_ref());
    let about_extension = extra.and_then(|extra| extra.question);
    Some(Question {
        turn: turn.id.clone(),
        call: call.tool_call_id.clone(),
        title: call.invocation_message.as_text().to_owned(),
        input: match &call.tool_input {
            Some(ToolInput::Inline(input)) => Input::Known(input.clone()),
            Some(ToolInput::ContentRef(_)) => Input::Coming,
            _ => Input::Hidden,
        },
        diff: about_extension.and_then(|question| question.diff),
        reason: reason.to_owned(),
    })
}

/// The input of the same call.
pub fn question_input(chat: &mut ChatState) -> Option<&mut Option<ToolInput>> {
    let turn = chat.active_turn.as_mut()?;
    turn.response_parts.iter_mut().find_map(|part| match part {
        ResponsePart::ToolCall(part) => match &mut part.tool_call {
            ToolCallState::PendingConfirmation(call) => Some(&mut call.tool_input),
            _ => None,
        },
        _ => None,
    })
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Stage {
    Writing,
    /// It's known what the call will do.
    Known,
    /// The user was asked, which says everything about the call.
    Asked,
    Running,
    Ended,
}

impl Stage {
    fn of(call: &ToolCallState) -> Self {
        match call {
            ToolCallState::Streaming(_) | ToolCallState::Unknown(_) => Self::Writing,
            ToolCallState::PendingConfirmation(_) => Self::Asked,
            ToolCallState::Running(_) | ToolCallState::AuthRequired(_) => Self::Running,
            _ => Self::Ended,
        }
    }
}

fn describe(
    call: &ToolCallState,
    stage: Stage,
    is_new: bool,
    last_call: &mut Option<String>,
    screen: &mut dyn Screen,
) {
    if stage < Stage::Running {
        return;
    }
    if is_new {
        screen.note(&format!("- {}", title(call)));
        for line in command_lines(call) {
            screen.note(&format!("    {line}"));
        }
        *last_call = Some(call_id(call).to_owned());
    }
    // Right below its own lines, it's clear which call is meant.
    let is_below = last_call.as_deref() == Some(call_id(call));
    let short = short_title(title(call));
    let ends = |how: &str| match is_below {
        true => format!("  It {how}."),
        false => format!("- {short} {how}."),
    };
    match call {
        ToolCallState::Completed(done) => {
            let extra: CallExtra = extension::from_meta(done.meta.as_ref()).unwrap_or_default();
            let time = extra.duration.unwrap_or_default();
            if done.success {
                let details = done.structured_content.as_ref();
                let goes_on =
                    details.and_then(|details| details.get("ended")) == Some(&"goes_on".into());
                if goes_on || time >= QUICK {
                    let name = if is_below { "It" } else { &short };
                    // Only the call is over then.
                    let how = if goes_on {
                        "goes on in the background"
                    } else {
                        "is done"
                    };
                    screen.note(&format!("  {name} {how} after {}.", duration(time)));
                    *last_call = None;
                }
                let thrown_away = ThrownAway::of(done.structured_content.as_ref());
                for line in thrown_away.describe() {
                    screen.note(&format!("  {line}."));
                }
                return;
            }
            screen.note(&ends(match extra.end {
                Some(CallEnding::Cancelled) => "was ended",
                Some(CallEnding::Unknown) => "was lost, so its outcome is unknown",
                Some(CallEnding::NotRun) => "couldn't run",
                Some(CallEnding::Unfinished) => "was still running",
                None => "has failed",
            }));
            *last_call = None;
            // In the other cases, what the model gets to read only says the same again.
            if matches!(extra.end, None | Some(CallEnding::NotRun)) {
                let content = done.content.as_deref().unwrap_or_default();
                for line in last_lines(content, call_id(call)) {
                    screen.note(&format!("  | {line}"));
                }
            }
        }
        ToolCallState::Cancelled(gone) => {
            screen.note(&ends(match gone.reason {
                ToolCallCancellationReason::Skipped => "was skipped",
                _ => "wasn't allowed",
            }));
            *last_call = None;
        }
        _ => {}
    }
}

/// The lines of a command after the first one, which is the title. There are none if the host has
/// left out the input because it's too long.
fn command_lines(call: &ToolCallState) -> Vec<String> {
    let input = match call {
        ToolCallState::Running(call) => &call.tool_input,
        ToolCallState::AuthRequired(call) => &call.tool_input,
        ToolCallState::PendingResultConfirmation(call) => &call.tool_input,
        ToolCallState::Completed(call) => &call.tool_input,
        ToolCallState::Cancelled(call) => &call.tool_input,
        _ => &None,
    };
    let Some(ToolInput::Inline(input)) = input else {
        return Vec::new();
    };
    let input: Value = serde_json::from_str(input).unwrap_or_default();
    let command = input["command"].as_str().unwrap_or_default();
    let lines = command.split(['\r', '\n']);
    let mut lines = lines.filter(|line| !line.trim().is_empty()).skip(1);
    let shown = lines.by_ref().take(COMMAND_LINES);
    let mut shown: Vec<String> = shown.map(str::to_owned).collect();
    if lines.next().is_some() {
        shown.push("…".into());
    }
    shown
}

/// A title for a line that comes after the call was shown: at most 60 characters, the last one
/// a "…" if something is missing.
fn short_title(title: &str) -> String {
    if title.chars().count() <= SHORT_TITLE {
        return title.to_owned();
    }
    let kept: String = title.chars().take(SHORT_TITLE - 1).collect();
    format!("{kept}…")
}

pub fn title(call: &ToolCallState) -> &str {
    match call {
        ToolCallState::PendingConfirmation(call) => call.invocation_message.as_text(),
        ToolCallState::Running(call) => call.invocation_message.as_text(),
        ToolCallState::Completed(call) => call.invocation_message.as_text(),
        ToolCallState::Cancelled(call) => call.invocation_message.as_text(),
        ToolCallState::Streaming(call) => &call.display_name,
        _ => "A call",
    }
}

fn last_lines<'a>(content: &'a [ToolResultContent], id: &str) -> Vec<Cow<'a, str>> {
    let mut lines = Vec::new();
    for part in content {
        match part {
            ToolResultContent::Text(text) => lines.extend(text.text.lines().map(Cow::Borrowed)),
            ToolResultContent::Resource(_) => {
                let (program, id) = (program(), short_id(id));
                let id = if is_word(id) { id } else { "ID" };
                let hint = format!("(See `{program} output SESSION {id}` for what it printed.)");
                lines.push(hint.into());
            }
            _ => {}
        }
    }
    lines.retain(|line| !line.trim().is_empty());
    lines.drain(..lines.len().saturating_sub(OUTPUT_LINES));
    lines
}

pub fn duration(millis: i64) -> String {
    let seconds = millis / 1_000;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3_600 => format!("{} min {} s", seconds / 60, seconds % 60),
        _ => format!("{} h {} min", seconds / 3_600, seconds / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[derive(Default)]
    struct Paper(String);

    impl Screen for Paper {
        fn say(&mut self, piece: &str) {
            self.0.push_str(piece);
        }

        fn note(&mut self, line: &str) {
            self.0.push_str(&format!("[{line}]\n"));
        }

        fn prompt(&mut self, _: &str, text: &str, attached: &[String]) {
            self.0.push_str(&format!("> {text}\n"));
            attached.iter().for_each(|line| self.note(line));
        }
    }

    fn chat(turns: Value, active: Value) -> ChatState {
        let mut chat = json!({
            "resource": "c",
            "title": "",
            "status": 1,
            "modifiedAt": "",
            "turns": turns,
        });
        if !active.is_null() {
            chat["activeTurn"] = active;
        }
        serde_json::from_value(chat).unwrap()
    }

    fn turn(id: &str, state: &str, parts: Value) -> Value {
        let mut turn = json!({
            "id": id,
            "startedAt": "2026-01-01T00:00:00.000Z",
            "message": { "text": format!("prompt {id}"), "origin": { "kind": "user" } },
            "responseParts": parts,
        });
        if !state.is_empty() {
            turn["state"] = state.into();
        }
        turn
    }

    fn text(id: &str, content: &str) -> Value {
        json!({ "kind": "markdown", "id": id, "content": content })
    }

    fn call(status: &str) -> Value {
        json!({ "kind": "toolCall", "toolCall": {
            "status": status,
            "toolCallId": "x",
            "toolName": "shell",
            "displayName": "shell",
            "invocationMessage": "Run it",
            "pastTenseMessage": "Run it",
            "confirmed": "not-needed",
            "success": false,
            "content": [{ "type": "text", "text": "a\nb\n" }],
            "_meta": { "sepulkit": { "duration": 65_000 } },
        } })
    }

    fn note(about: Value) -> Value {
        let text = about["title"].as_str().unwrap_or("Note").to_owned();
        let meta = json!({ "sepulkit": about });
        json!({ "kind": "systemNotification", "content": text, "_meta": meta })
    }

    fn changes() -> Value {
        note(json!({ "kind": "changes", "title": "1 file changed", "list": "x:/1" }))
    }

    /// Or whoever waits for the end of the work would go on in the middle of it.
    #[test]
    fn what_has_come_of_a_turn_doesnt_hide_that_it_was_steered() {
        let steered = || note(json!({ "kind": "steered" }));
        for (parts, expected) in [
            (json!([steered(), changes()]), true),
            (json!([changes()]), false),
            (json!([steered(), text("a", "Done."), changes()]), false),
        ] {
            let turn = serde_json::from_value(turn("1", "complete", parts)).unwrap();
            assert_eq!(was_steered(&turn), expected, "{turn:?}");
        }
    }

    /// If it went on after a failure, it can be that nobody has ever found out what had come of it until then.
    #[test]
    fn only_the_last_word_counts_about_what_has_come_of_a_turn() {
        let looking = || {
            let title = "Looking at what has changed";
            note(json!({ "kind": "changes", "title": title, "list": "x:/1", "isLooking": true }))
        };
        for (parts, expected) in [
            (
                json!([looking(), text("a", "Done."), changes()]),
                "Done.\n\n[1 file changed]\n",
            ),
            (
                json!([changes(), text("a", "Done."), looking()]),
                "[1 file changed]\nDone.\n\n[Looking at what has changed]\n",
            ),
        ] {
            let turn = serde_json::from_value(turn("1", "complete", parts)).unwrap();
            let mut paper = Paper::default();
            show_turn(&turn, &mut paper);
            assert_eq!(paper.0, format!("> prompt 1\n{expected}"));
        }
    }

    #[test]
    fn a_turn_is_shown_once_however_it_arrives() {
        let steps = [
            chat(json!([]), turn("1", "", json!([]))),
            chat(json!([]), turn("1", "", json!([text("a", "Let me")]))),
            chat(
                json!([]),
                turn("1", "", json!([text("a", "Let me see."), call("running")])),
            ),
            chat(
                json!([]),
                turn(
                    "1",
                    "",
                    json!([text("a", "Let me see."), call("completed")]),
                ),
            ),
            chat(
                json!([]),
                turn(
                    "1",
                    "",
                    json!([text("a", "Let me see."), call("completed"), text("b", "Do")]),
                ),
            ),
            chat(
                json!([]),
                turn(
                    "1",
                    "",
                    json!([
                        text("a", "Let me see."),
                        call("completed"),
                        text("b", "Don")
                    ]),
                ),
            ),
            chat(
                json!([turn(
                    "1",
                    "complete",
                    json!([
                        text("a", "Let me see."),
                        call("completed"),
                        text("b", "Done.")
                    ])
                )]),
                turn("2", "", json!([])),
            ),
        ];
        // An older text doesn't disturb the one that's being written.
        let expected = "> prompt 1\nLet me see.\n\n[- Run it]\n[  It has failed.]\n[  | a]\n\
                        [  | b]\nDone.\n\n> prompt 2\n";
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        for step in &steps {
            progress.follow(step, &mut paper);
            progress.follow(step, &mut paper);
        }
        assert_eq!(paper.0, expected);

        // Someone who was away for a while sees the same, except for what was only a moment.
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        progress.follow(&steps[1], &mut paper);
        progress.follow(steps.last().unwrap(), &mut paper);
        assert_eq!(paper.0, expected);
    }

    fn long_call(status: &str, title: &str, millis: i64, success: bool) -> Value {
        json!({ "kind": "toolCall", "toolCall": {
            "status": status,
            "toolCallId": "x",
            "toolName": "shell",
            "displayName": "shell",
            "invocationMessage": title,
            "pastTenseMessage": title,
            "confirmed": "not-needed",
            "success": success,
            "content": [{ "type": "text", "text": "a\nb\n" }],
            "_meta": { "sepulkit": { "duration": millis } },
        } })
    }

    fn running_with_input(input: Value) -> Value {
        let mut call = call("running");
        call["toolCall"]["toolInput"] = input;
        call
    }

    #[test]
    fn a_running_command_shows_six_nonempty_continuation_lines() {
        let call = running_with_input(json!({
            "command": "cd C:\\some\\folder ...\r\ncargo fmt --all\r\n\r\ncargo test -p sepulkit-cli\rthird\rfourth\r\nfifth\nsixth\nseventh"
        }).to_string().into());
        let active = turn("1", "", json!([call]));
        let mut paper = Paper::default();
        Progress::default().follow(&chat(json!([]), active), &mut paper);
        assert_eq!(
            paper.0,
            "> prompt 1\n[- Run it]\n[    cargo fmt --all]\n[    cargo test -p sepulkit-cli]\n[    third]\n[    fourth]\n[    fifth]\n[    sixth]\n[    …]\n"
        );
    }

    #[test]
    fn a_running_command_doesnt_load_long_or_noncommand_input() {
        for input in [
            json!({ "uri": "file:///large-input", "sizeHint": 100_000 }),
            json!({ "command": "just one line" }).to_string().into(),
            json!({ "other": "first\\nsecond" }).to_string().into(),
        ] {
            let call = running_with_input(input);
            let active = turn("1", "", json!([call]));
            let mut paper = Paper::default();
            Progress::default().follow(&chat(json!([]), active), &mut paper);
            assert_eq!(paper.0, "> prompt 1\n[- Run it]\n");
        }
    }

    #[test]
    fn a_leading_blank_doesnt_repeat_the_first_command_line() {
        let mut call = running_with_input(
            json!({ "command": "\ncd C:\\some\\folder ...\ncargo fmt --all" })
                .to_string()
                .into(),
        );
        call["toolCall"]["invocationMessage"] = "Run cd C:\\some\\folder ...".into();
        let active = turn("1", "", json!([call]));
        let mut paper = Paper::default();
        Progress::default().follow(&chat(json!([]), active), &mut paper);
        assert_eq!(
            paper.0,
            "> prompt 1\n[- Run cd C:\\some\\folder ...]\n[    cargo fmt --all]\n"
        );
    }

    #[test]
    fn show_includes_the_command_when_a_call_is_already_completed() {
        let mut call = call("completed");
        call["toolCall"]["toolInput"] = json!({
            "command": "cd C:\\some\\folder ...\ncargo fmt --all\n\ncargo test -p sepulkit-cli"
        })
        .to_string()
        .into();
        let turn: Turn = serde_json::from_value(turn("1", "complete", json!([call]))).unwrap();
        let mut paper = Paper::default();
        show_turn(&turn, &mut paper);
        assert_eq!(
            paper.0,
            "> prompt 1\n[- Run it]\n[    cargo fmt --all]\n[    cargo test -p sepulkit-cli]\n[  It has failed.]\n[  | a]\n[  | b]\n"
        );
    }

    #[test]
    fn a_new_quick_completion_has_no_ending_line() {
        let quick = turn(
            "1",
            "complete",
            json!([long_call("completed", "Run quick", 1_000, true)]),
        );
        let turn: Turn = serde_json::from_value(quick).unwrap();
        let mut paper = Paper::default();
        show_turn(&turn, &mut paper);
        assert_eq!(paper.0, "> prompt 1\n[- Run quick]\n");
    }

    #[test]
    fn a_command_that_goes_on_isnt_done() {
        let mut call = long_call("completed", "Run it", 75_100, true);
        call["toolCall"]["structuredContent"] = json!({ "ended": "goes_on" });
        let turn: Turn = serde_json::from_value(turn("1", "complete", json!([call]))).unwrap();
        let mut paper = Paper::default();
        show_turn(&turn, &mut paper);
        assert_eq!(
            paper.0,
            "> prompt 1\n[- Run it]\n[  It goes on in the background after 1 min 15 s.]\n"
        );
    }

    #[test]
    fn a_call_uses_it_only_if_it_was_the_last_transcript_output() {
        let first = call("running");
        let mut second = call("running");
        second["toolCall"]["toolCallId"] = "y".into();
        second["toolCall"]["invocationMessage"] = "Run next".into();
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        progress.follow(
            &chat(
                json!([]),
                turn("1", "", json!([first.clone(), second.clone()])),
            ),
            &mut paper,
        );
        progress.follow(
            &chat(json!([]), turn("1", "", json!([call("completed"), second]))),
            &mut paper,
        );
        assert_eq!(
            paper.0,
            "> prompt 1\n[- Run it]\n[- Run next]\n[- Run it has failed.]\n[  | a]\n[  | b]\n"
        );
    }

    #[test]
    fn a_title_is_cut_only_on_a_line_after_it_was_shown() {
        let title = format!("{} tail", "x".repeat(70));
        // Shown when it started, then it's slow and done: the ending refers to it as "It".
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let start = turn("1", "", json!([long_call("running", &title, 0, false)]));
        progress.follow(&chat(json!([]), start), &mut paper);
        let end = turn(
            "1",
            "",
            json!([long_call("completed", &title, 65_000, true)]),
        );
        progress.follow(&chat(json!([]), end), &mut paper);
        let expected = format!("> prompt 1\n[- {title}]\n[  It is done after 1 min 5 s.]\n");
        assert_eq!(paper.0, expected);

        // Shown when it started, then it fails: the same.
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let start = turn("1", "", json!([long_call("running", &title, 0, false)]));
        progress.follow(&chat(json!([]), start), &mut paper);
        let end = turn(
            "1",
            "",
            json!([long_call("completed", &title, 1_000, false)]),
        );
        progress.follow(&chat(json!([]), end), &mut paper);
        let expected = format!("> prompt 1\n[- {title}]\n[  It has failed.]\n[  | a]\n[  | b]\n");
        assert_eq!(paper.0, expected);

        // Seen for the first time when it has already failed: title, then its ending.
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let only = turn(
            "1",
            "",
            json!([long_call("completed", &title, 1_000, false)]),
        );
        progress.follow(&chat(json!([]), only), &mut paper);
        let expected = format!("> prompt 1\n[- {title}]\n[  It has failed.]\n[  | a]\n[  | b]\n");
        assert_eq!(paper.0, expected);

        // Seen for the first time when it's done after a while: the line after the first is short.
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let only = turn(
            "1",
            "",
            json!([long_call("completed", &title, 65_000, true)]),
        );
        progress.follow(&chat(json!([]), only), &mut paper);
        let expected = format!("> prompt 1\n[- {title}]\n[  It is done after 1 min 5 s.]\n");
        assert_eq!(paper.0, expected);
    }

    #[test]
    fn a_short_title_is_kept_whole() {
        assert_eq!(short_title("Run it"), "Run it");
        assert_eq!(short_title(&"ü".repeat(60)), "ü".repeat(60));
        assert_eq!(short_title(&"ü".repeat(61)), format!("{}…", "ü".repeat(59)));
        // Characters, not bytes: an emoji is one of them.
        let cut = short_title(&"🙂".repeat(100));
        assert_eq!(cut.chars().count(), 60);
        assert_eq!(cut, format!("{}…", "🙂".repeat(59)));
    }

    /// A session that's just being imported only has the ends of its longest turns.
    #[test]
    fn what_was_missing_in_a_turn_isnt_news() {
        let part = json!([
            text("a", "Start."),
            text("b", "Much is missing."),
            text("c", "End.")
        ]);
        let all = json!([text("a", "Start."), call("completed"), text("c", "End.")]);
        let recent = chat(json!([turn("1", "complete", part)]), Value::Null);
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        progress.skip(&recent);
        let whole = json!([turn("0", "complete", json!([])), turn("1", "complete", all)]);
        let whole = chat(whole, turn("2", "", json!([text("d", "New.")])));
        progress.complete(&whole);
        progress.follow(&whole, &mut paper);
        assert_eq!(paper.0, "> prompt 2\nNew.");
    }

    /// A picture divides a text into several parts, but it's still one text.
    #[test]
    fn a_text_with_pictures_is_shown_as_it_was_written() {
        let picture = json!({ "kind": "contentRef", "uri": "x:/a?address=a.png" });
        let start = text("a", "One:\n\n![](a.png)\n\n");
        let steps = [
            json!([start]),
            json!([start, picture]),
            json!([start, picture, text("a+1", "Two\n")]),
            json!([start, picture, text("a+1", "Two\n"), text("b", "Three")]),
        ];
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        for parts in steps {
            progress.follow(&chat(json!([]), turn("1", "", parts)), &mut paper);
        }
        let expected = "> prompt 1\nOne:\n\n![](a.png)\n\nTwo\n\nThree";
        assert_eq!(paper.0, expected);
    }

    #[test]
    fn a_reply_that_broke_off_is_said_so() {
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let first = turn("1", "", json!([text("a", "Hel")]));
        progress.follow(&chat(json!([]), first), &mut paper);
        let second = turn("1", "", json!([text("b", "Hello.")]));
        progress.follow(&chat(json!([]), second), &mut paper);
        let end = turn("1", "cancelled", json!([text("b", "Hello.")]));
        progress.follow(&chat(json!([end]), Value::Null), &mut paper);

        let expected = "> prompt 1\nHel\n\n[The reply broke off. The model starts again.]\nHello.\n\n\
                        [Stopped.]\n";
        assert_eq!(paper.0, expected);
    }

    /// Another program was still at work on it.
    #[test]
    fn an_unfinished_turn_wasnt_stopped() {
        let mut call = call("completed");
        call["toolCall"]["_meta"]["sepulkit"]["end"] = "unfinished".into();
        let note = json!({
            "kind": "systemNotification",
            "content": "There's more.",
            "_meta": { "sepulkit": { "kind": "unfinished" } },
        });
        let turn = turn("1", "cancelled", json!([call, note]));
        let mut paper = Paper::default();
        Progress::default().follow(&chat(json!([turn]), Value::Null), &mut paper);
        let expected = "> prompt 1\n[- Run it]\n[  It was still running.]\n[There's more.]\n";
        assert_eq!(paper.0, expected);
    }

    #[test]
    fn what_was_skipped_isnt_shown() {
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let old = turn("1", "complete", json!([text("a", "Old.")]));
        progress.skip(&chat(json!([old.clone()]), Value::Null));
        progress.follow(&chat(json!([old.clone()]), Value::Null), &mut paper);
        assert_eq!(paper.0, "");

        let new = turn("2", "complete", json!([text("b", "New.")]));
        progress.follow(&chat(json!([old, new]), Value::Null), &mut paper);
        assert_eq!(paper.0, "> prompt 2\nNew.\n\n");
    }

    #[test]
    fn whoever_was_there_from_the_start_sees_everything() {
        let first = turn("1", "complete", json!([text("a", "One.")]));
        let second = turn("2", "", json!([text("b", "Two.")]));
        let now = chat(json!([first]), second);
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        progress.skip(&chat(json!([]), Value::Null));
        progress.follow(&now, &mut paper);
        assert_eq!(paper.0, "> prompt 1\nOne.\n\n> prompt 2\nTwo.");

        // Someone who comes later only wants to know what's going on.
        let mut paper = Paper::default();
        Progress::default().follow(&now, &mut paper);
        assert_eq!(paper.0, "> prompt 2\nTwo.");
    }

    #[test]
    fn a_failed_turn_can_go_on() {
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let failed = turn("1", "error", json!([text("a", "Hel")]));
        progress.skip(&chat(json!([failed]), Value::Null));
        // It may be over before anyone looks.
        let stopped = turn(
            "1",
            "cancelled",
            json!([text("a", "Hel"), text("b", "Hello.")]),
        );
        for _ in 0..2 {
            progress.follow(&chat(json!([stopped.clone()]), Value::Null), &mut paper);
        }
        assert_eq!(paper.0, "Hello.\n\n[Stopped.]\n");
    }

    fn asking(input: Value) -> ChatState {
        let mut call = call("pending-confirmation");
        call["toolCall"]["toolInput"] = input;
        let parts = json!([text("a", "Hello."), call]);
        chat(json!([]), turn("1", "", parts))
    }

    #[test]
    fn a_question_is_never_skipped() {
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        // It's too long, so it isn't there yet.
        let coming = asking(json!({ "uri": "somewhere" }));
        progress.skip(&coming);
        progress.follow(&coming, &mut paper);
        assert_eq!(paper.0, "");

        let input = json!({ "command": "a\nb\n", "folder": "x", "limit": 5 });
        let known = asking(input.to_string().into());
        progress.follow(&known, &mut paper);
        progress.follow(&known, &mut paper);
        let expected = "[? Run it]\n[  command:]\n[    a]\n[    b]\n[  folder: x]\n[  limit: 5]\n\
                        [  Needs your approval. ]\n";
        assert_eq!(paper.0, expected);
    }

    #[test]
    fn a_question_hides_nothing() {
        let show = |input: Value| {
            let question = question(&asking(input.to_string().into())).unwrap();
            question.describe_all()
        };
        let hidden = "  ! Some of this has characters that are usually invisible. They're shown as \
                      marks such as `[U+200B]` or `␍`.";
        // PowerShell would run two commands.
        assert_eq!(
            show(json!({ "command": "echo hi\rrm x" })),
            ["? Run it", hidden, "  command:", "    echo hi␍", "    rm x"]
        );
        let shown = show(json!({ "\nfolder": ["\u{202e}a"], "command": "rm ’a’" }));
        let [_, warnings @ .., folder, command] = &shown[..] else {
            panic!("{shown:?}");
        };
        assert_eq!(folder, "   folder: [\"[U+202E]a\"]");
        assert_eq!(command, "  command: rm [U+2019]a[U+2019]");
        assert_eq!((warnings.len(), &*warnings[0]), (2, hidden));
        assert!(
            warnings[1].contains("PowerShell takes them for"),
            "{warnings:?}"
        );
        // The first letter of the name is a Russian one.
        let shown = show(json!({ "text": "https://\u{430}pple.com" }));
        assert!(
            shown[1].contains("letters from another alphabet: `[U+0430]pple.com`"),
            "{shown:?}"
        );
        assert_eq!(show(json!({ "text": "It's fine – really." })).len(), 2);

        // An `edit` can have many changes, and people have to see what they agree to.
        let shown = show(json!({ "changes": [
            { "path": "a", "old_text": "one\ntwo\n", "new_text": "1" },
            { "path": "b", "old_text": "x", "new_text": "\u{202e}y", "all": true },
        ] }));
        let expected = [
            "? Run it",
            hidden,
            "  changes, 1 of 2:",
            "    path: a",
            "    old_text:",
            "      one",
            "      two",
            "    new_text: 1",
            "  changes, 2 of 2:",
            "    path: b",
            "    old_text: x",
            "    new_text: [U+202E]y",
            "    all: true",
        ];
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_long_question_says_that_there_is_more() {
        let long = json!({ "text": "x\n".repeat(100) }).to_string();
        let question = question(&asking(long.into())).unwrap();
        assert_eq!(question.describe_all().len(), 102);
        let (lines, is_all) = question.describe();
        assert_eq!((lines.len(), is_all), (QUESTION_LINES, false));

        let wide = json!({ "text": "ü".repeat(1000) }).to_string();
        let question = super::question(&asking(wide.into())).unwrap();
        let (lines, is_all) = question.describe();
        assert_eq!(
            (lines[1].chars().count(), is_all),
            (QUESTION_WIDTH + 1, false)
        );
    }

    #[test]
    fn one_turn_can_be_enough() {
        let mut paper = Paper::default();
        let mut progress = Progress::of("2");
        let first = turn("1", "complete", json!([text("a", "Old.")]));
        let second = turn("2", "", json!([text("b", "Ne")]));
        let third = turn("3", "", json!([text("c", "Newer.")]));
        progress.follow(&chat(json!([]), first.clone()), &mut paper);
        progress.follow(&chat(json!([first.clone()]), second), &mut paper);
        let second = turn("2", "complete", json!([text("b", "New.")]));
        for _ in 0..2 {
            let turns = json!([first.clone(), second.clone()]);
            progress.follow(&chat(turns, third.clone()), &mut paper);
        }
        assert_eq!(paper.0, "> prompt 2\nNew.\n\n");
    }

    #[test]
    fn times_are_easy_to_read() {
        assert_eq!(duration(2_400), "2 s");
        assert_eq!(duration(65_000), "1 min 5 s");
        assert_eq!(duration(7_260_000), "2 h 1 min");
    }
}
