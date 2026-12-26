//! Shows turns as text, all at once or while they happen.

use ahp_types::state::{
    ChatState, ResponsePart, ToolCallCancellationReason, ToolCallState, ToolInput,
    ToolResultContent, Turn, TurnState,
};
use kedge_link::extension::{self, CallEnding, CallExtra};

/// How long a call may take before it's worth saying that it has ended.
const QUICK: i64 = 2_000;

/// How many lines of a failed call's output are shown.
const OUTPUT_LINES: usize = 5;

/// Where the text goes.
pub trait Screen {
    /// What the model says. It may come in pieces, and a piece can end anywhere.
    fn say(&mut self, piece: &str);
    /// A line about what's going on.
    fn note(&mut self, line: &str);
    /// The user's own words, which have started this turn.
    fn prompt(&mut self, turn: &str, text: &str);
}

/// Shows a chat as it goes on. It only looks at the state, so it doesn't matter whether that came
/// in small steps, or all at once after a lost connection.
#[derive(Default)]
pub struct Progress {
    /// Nothing else is shown than this turn.
    only: Option<String>,
    /// The turn that was shown last.
    turn: String,
    /// How much of it was shown already.
    parts: Vec<Shown>,
    /// How it had ended then. A failed turn can go on.
    end: Option<TurnState>,
    is_in_text: bool,
    activity: Option<String>,
    /// The call that the last question was about.
    asked: Option<String>,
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
    prompt: &'a str,
    parts: &'a [ResponsePart],
    end: Option<TurnState>,
}

impl Progress {
    /// Only this turn matters, and what the agent asks, because it waits for an answer.
    pub fn of(turn: &str) -> Self {
        Self {
            only: Some(turn.to_owned()),
            ..Self::default()
        }
    }

    /// Everything up to here is known, so only what follows is shown.
    pub fn skip(&mut self, chat: &ChatState) {
        self.follow(chat, &mut Nowhere);
        self.asked = None;
    }

    /// Shows what's new.
    pub fn follow(&mut self, chat: &ChatState, screen: &mut dyn Screen) {
        let ended = chat.turns.iter().map(|turn| View {
            id: &turn.id,
            prompt: &turn.message.text,
            parts: &turn.response_parts,
            end: Some(turn.state),
        });
        let active = chat.active_turn.iter().map(|turn| View {
            id: &turn.id,
            prompt: &turn.message.text,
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
                None if self.turn.is_empty() => &turns[turns.len().saturating_sub(1)..],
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
                screen.note(activity);
            }
        }
        if let Some(question) = question(chat)
            && self.asked.as_ref() != Some(&question.call)
        {
            self.end_text(screen);
            screen.note(&format!("? {}", question.title));
            if let Some(input) = &question.input {
                screen.note(&format!("  {input}"));
            }
            screen.note(&format!("  Needs your approval. {}", question.reason));
            self.asked = Some(question.call);
        }
    }

    fn show(&mut self, turn: &View, screen: &mut dyn Screen) {
        if self.turn != turn.id {
            self.end_text(screen);
            self.turn = turn.id.to_owned();
            self.parts.clear();
            self.end = None;
            screen.prompt(turn.id, turn.prompt);
        }
        let parts = turn.parts;
        let ids: Vec<String> = parts.iter().enumerate().map(part_id).collect();
        let same = self.parts.iter().zip(&ids);
        let same = same.take_while(|(shown, id)| shown.id == **id).count();
        if same < self.parts.len() {
            self.end_text(screen);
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
        if turn.end == Some(TurnState::Cancelled) && self.end != turn.end {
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
                    screen.say(new);
                    self.is_in_text = true;
                }
                if !is_last {
                    self.end_text(screen);
                }
                text.content.len()
            }
            ResponsePart::ToolCall(call) => {
                let stage = Stage::of(&call.tool_call);
                if before < stage as usize {
                    self.end_text(screen);
                    let is_new = before < Stage::Known as usize;
                    describe(&call.tool_call, stage, is_new, screen);
                }
                stage as usize
            }
            ResponsePart::SystemNotification(note) if before == 0 => {
                self.end_text(screen);
                screen.note(note.content.as_text());
                1
            }
            ResponsePart::Error(error) if before == 0 => {
                self.end_text(screen);
                screen.note(&format!("The turn has failed: {}", error.error.message));
                1
            }
            // How long it has thought is only known at the end.
            ResponsePart::Reasoning(thinking) if before == 0 => match thinking.duration {
                Some(time) if time >= QUICK => {
                    self.end_text(screen);
                    screen.note(&format!("Thought for {}.", duration(time)));
                    1
                }
                _ => 0,
            },
            _ => before,
        }
    }

    fn end_text(&mut self, screen: &mut dyn Screen) {
        if std::mem::take(&mut self.is_in_text) {
            screen.say("\n\n");
        }
    }
}

struct Nowhere;

impl Screen for Nowhere {
    fn say(&mut self, _: &str) {}
    fn note(&mut self, _: &str) {}
    fn prompt(&mut self, _: &str, _: &str) {}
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
    Progress::default().follow(&chat(vec![turn.clone()]), screen);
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

/// A call that waits for the user.
pub struct Question {
    pub turn: String,
    pub call: String,
    pub title: String,
    pub input: Option<String>,
    pub reason: String,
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
    Some(Question {
        turn: turn.id.clone(),
        call: call.tool_call_id.clone(),
        title: call.invocation_message.as_text().to_owned(),
        input: match &call.tool_input {
            Some(ToolInput::Inline(input)) => Some(input.clone()),
            _ => None,
        },
        reason: reason.to_owned(),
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

fn describe(call: &ToolCallState, stage: Stage, is_new: bool, screen: &mut dyn Screen) {
    let title = title(call);
    match (stage, call) {
        (Stage::Running, _) if is_new => screen.note(&format!("- {title}")),
        (Stage::Ended, ToolCallState::Completed(done)) => {
            let extra: CallExtra = extension::from_meta(done.meta.as_ref()).unwrap_or_default();
            let time = extra.duration.unwrap_or_default();
            let how = match (extra.end, done.success) {
                (Some(CallEnding::Cancelled), _) => "was ended",
                (Some(CallEnding::Unknown), _) => "was lost, so its outcome is unknown",
                (Some(CallEnding::NotRun), _) => "couldn't run",
                (None, true) => "is done",
                (None, false) => "has failed",
            };
            if done.success {
                if is_new {
                    screen.note(&format!("- {title}"));
                }
                if time >= QUICK {
                    screen.note(&format!("  {title} {how} after {}.", duration(time)));
                }
                return;
            }
            screen.note(&format!("- {title} {how}."));
            // In the other cases, what the model gets to read only says the same again.
            if matches!(extra.end, None | Some(CallEnding::NotRun)) {
                for line in last_lines(done.content.as_deref().unwrap_or_default()) {
                    screen.note(&format!("  | {line}"));
                }
            }
        }
        (Stage::Ended, ToolCallState::Cancelled(gone)) => {
            let how = match gone.reason {
                ToolCallCancellationReason::Skipped => "was skipped",
                _ => "wasn't allowed",
            };
            screen.note(&format!("- {title} {how}."));
        }
        _ => {}
    }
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

fn last_lines(content: &[ToolResultContent]) -> Vec<&str> {
    let texts = content.iter().filter_map(|part| match part {
        ToolResultContent::Text(text) => Some(text.text.as_str()),
        ToolResultContent::Resource(_) => Some("(See `kedge output` for what it printed.)"),
        _ => None,
    });
    let lines = texts
        .flat_map(str::lines)
        .filter(|line| !line.trim().is_empty());
    let mut lines: Vec<&str> = lines.collect();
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

        fn prompt(&mut self, _: &str, text: &str) {
            self.0.push_str(&format!("> {text}\n"));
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
            "_meta": { "kedge": { "duration": 65_000 } },
        } })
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
        let expected = "> prompt 1\nLet me see.\n\n[- Run it]\n[- Run it has failed.]\n[  | a]\n\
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
        progress.follow(&steps[4], &mut paper);
        assert_eq!(paper.0, expected.replace("[- Run it]\n", ""));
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

    #[test]
    fn a_question_is_never_skipped() {
        let mut paper = Paper::default();
        let mut progress = Progress::default();
        let parts = json!([text("a", "Hello."), call("pending-confirmation")]);
        let asking = chat(json!([]), turn("1", "", parts));
        progress.skip(&asking);
        progress.follow(&asking, &mut paper);
        progress.follow(&asking, &mut paper);
        assert_eq!(paper.0, "[? Run it]\n[  Needs your approval. ]\n");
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
