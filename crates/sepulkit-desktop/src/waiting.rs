//! When the agent gets a prompt, and what one waits for that its host already has, in words.

use ahp_types::state::{
    ChatState, Message, MessageKind, PendingMessage, ResponsePart, ToolCallState,
};
use sepulkit_link::extension::{MessageExtra, SessionExtra, from_meta};

use crate::{
    automations,
    host::{self, Host},
    work::When,
};

/// When the agent gets a prompt if the user just sends it. The host decides that in the same way once it's
/// there, see [`Timing`](sepulkit_link::extension::Timing). If something else goes on by then, so does this.
pub fn usual(host: &Host, session: &str, chat: Option<&ChatState>) -> When {
    let turn = chat.and_then(|chat| chat.active_turn.as_ref());
    let is_run = turn.is_some_and(|turn| {
        // The end of a command wakes the agent, and only the automation knows whose that was.
        let is_note = turn.message.origin.kind == MessageKind::SystemNotification;
        is_for_run(&turn.message) || is_note && automations::is_at_work_in(host, session)
    });
    match is_run && !chat.is_some_and(host::is_asking) {
        true => When::Later,
        false => When::Now,
    }
}

/// Whether this is for the run of an automation, and not for the user.
pub fn is_for_run(message: &Message) -> bool {
    let extra: Option<MessageExtra> = from_meta(message.meta.as_ref());
    message.origin.kind == MessageKind::Automation || extra.is_some_and(|it| it.work.is_some())
}

/// `when` is what the user has said last about it. The host may not know that yet.
pub fn waits_for(
    waiting: &PendingMessage,
    when: When,
    chat: &ChatState,
    extra: &SessionExtra,
) -> &'static str {
    let is_for_run = is_for_run(&waiting.message);
    let is_held = extra.held.contains(&waiting.id);
    let has_turn = chat.active_turn.is_some();
    match when {
        _ if is_for_run && is_held => "waits until you say how it goes on",
        _ if is_for_run && !has_turn => "starts by itself",
        _ if is_held || !has_turn => "waits for you",
        When::Later if is_for_run => "comes after this turn",
        When::Later => "after this turn",
        When::Now => before_the_next_step(chat),
    }
}

/// No model takes a prompt while it's thinking or writing, and that can take minutes. Without a word about
/// that, people think that the prompt was lost.
fn before_the_next_step(chat: &ChatState) -> &'static str {
    let mut parts = chat
        .active_turn
        .iter()
        .flat_map(|turn| &turn.response_parts)
        .rev();
    // A command goes on in the background, but not every call can do that.
    let is_running = |part: &ResponsePart| match part {
        ResponsePart::ToolCall(part) => matches!(part.tool_call, ToolCallState::Running(_)),
        _ => false,
    };
    match parts.any(is_running) {
        true => "waits for the end of a call",
        // The conversation says what the agent waits for itself, such as extensions.
        false if chat.activity.is_some() => "before the next step",
        false => "waits for the model",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn chat(turn: Option<Value>, activity: Option<&str>) -> ChatState {
        let turn = turn.map(|parts| {
            let message = json!({ "text": "Go", "origin": { "kind": "user" } });
            let since = "2026-06-10T12:00:00Z";
            json!({ "id": "1", "startedAt": since, "message": message, "responseParts": parts })
        });
        serde_json::from_value(json!({
            "resource": "ahp-chat:/1", "title": "Chat", "status": 1, "turns": [],
            "modifiedAt": "2026-06-10T12:00:00Z", "activeTurn": turn, "activity": activity,
        }))
        .unwrap()
    }

    fn prompt(origin: &str) -> PendingMessage {
        let message = json!({ "text": "And this", "origin": { "kind": origin } });
        serde_json::from_value(json!({ "id": "a", "message": message })).unwrap()
    }

    #[test]
    fn a_prompt_says_what_it_waits_for() {
        let call = |status: &str| {
            json!({ "kind": "toolCall", "toolCall": {
                "status": status, "toolCallId": status, "toolName": "shell", "displayName": "shell",
                "invocationMessage": "Run x", "confirmed": "not-needed",
            } })
        };
        let thought = json!({ "kind": "reasoning", "id": "0", "content": "Hm." });
        let thinks = chat(Some(json!([thought])), None);
        // The model may have written all of these calls at once, and the second one hasn't begun.
        let runs = chat(
            Some(json!([thought, call("running"), call("streaming")])),
            None,
        );
        let writes = chat(Some(json!([call("streaming")])), None);
        let consults = chat(Some(json!([])), Some("Waiting for extensions"));
        let rests = chat(None, None);

        let extra = SessionExtra::default();
        let held = SessionExtra {
            held: vec!["a".into()],
            ..SessionExtra::default()
        };
        for (chat, extra, when, own, of_a_run) in [
            (&thinks, &extra, When::Now, "waits for the model", None),
            (&writes, &extra, When::Now, "waits for the model", None),
            (
                &runs,
                &extra,
                When::Now,
                "waits for the end of a call",
                None,
            ),
            (&consults, &extra, When::Now, "before the next step", None),
            (
                &thinks,
                &extra,
                When::Later,
                "after this turn",
                Some("comes after this turn"),
            ),
            (
                &rests,
                &extra,
                When::Now,
                "waits for you",
                Some("starts by itself"),
            ),
            (
                &thinks,
                &held,
                When::Now,
                "waits for you",
                Some("waits until you say how it goes on"),
            ),
        ] {
            let waits = |origin| waits_for(&prompt(origin), when, chat, extra);
            assert_eq!(waits("user"), own);
            assert_eq!(waits("automation"), of_a_run.unwrap_or(own));
        }
    }
}
