//! What the user wants. The transcript only says it, and the app does it.

use std::time::Duration;

use ahp_types::{
    actions::{
        ChatToolCallConfirmedAction, ChatTurnCancelledAction, ChatTurnResumeAction, StateAction,
    },
    state::{ToolCallCancellationReason, ToolCallConfirmationReason},
};

use crate::{
    contents::Read, document::Wish, drawings, gallery, link::Target, recording::Recording, undo,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// The agent may do what it has asked for.
    Approve {
        turn: String,
        call: String,
    },
    /// The same, and nothing in this session should ask any more. AHP has no action for that. The host
    /// also answers this call with yes when it hears of it.
    ApproveAll {
        turn: String,
        call: String,
    },
    Deny {
        turn: String,
        call: String,
    },
    Stop {
        turn: String,
    },
    /// Go on after a failure.
    Resume {
        turn: String,
    },
    SignIn,
    /// The turns before the first one, with AHP's `fetchTurns` and this cursor.
    LoadOlder {
        cursor: String,
    },
    /// A large content, with AHP's `resourceRead`.
    Read(Read),
    /// The same, but only because somebody looks for something and it could be in there. The answer goes
    /// to [`Transcript::read_for_search`](crate::view::Transcript::read_for_search).
    ReadForSearch(Read),
    /// The content of an image, in the same way. The answer goes to
    /// [`Transcript::image_loaded`](crate::view::Transcript::image_loaded).
    Image(gallery::Order),
    /// An extension should draw a block of code, with `x-sepulkit/render`. Its answer goes to
    /// [`Transcript::drawn`](crate::view::Transcript::drawn).
    Draw(drawings::Order),
    /// Takes back something that an agent has done, or puts it back again, with `x-sepulkit/undo`. The answer goes to
    /// [`Transcript::undone`](crate::view::Transcript::undone).
    Undo(undo::Order),
    /// A link, or a file that the agent has named.
    Open(Target),
    /// An image, above everything else. When it's closed, the transcript wants to know that, see
    /// [`Transcript::has_come_back`](crate::view::Transcript::has_come_back).
    Look(gallery::Look),
    /// A recording, from here on, whether it plays already or not. Nobody wants to hear two at the same time,
    /// so any other one ends. The app says with [`Transcript::set_heard`](crate::view::Transcript::set_heard)
    /// how it goes.
    Play {
        recording: Recording,
        from: Duration,
    },
    /// The one that plays should wait until the user goes on.
    Pause,
}

impl Want {
    /// The action that tells the host, if it's something that an action can say.
    pub fn action(&self) -> Option<StateAction> {
        let decide = |turn: &str, call: &str, approved: bool| {
            StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
                turn_id: turn.to_owned(),
                tool_call_id: call.to_owned(),
                meta: None,
                approved,
                confirmed: approved.then_some(ToolCallConfirmationReason::UserAction),
                reason: (!approved).then_some(ToolCallCancellationReason::Denied),
                edited_tool_input: None,
                user_suggestion: None,
                reason_message: None,
                selected_option_id: None,
            })
        };
        Some(match self {
            Self::Approve { turn, call } => decide(turn, call, true),
            Self::Deny { turn, call } => decide(turn, call, false),
            Self::Stop { turn } => StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
                turn_id: turn.clone(),
                // The host knows it better.
                duration: 0,
                meta: None,
            }),
            Self::Resume { turn } => StateAction::ChatTurnResume(ChatTurnResumeAction {
                turn_id: turn.clone(),
            }),
            Self::ApproveAll { .. }
            | Self::SignIn
            | Self::LoadOlder { .. }
            | Self::Read(_)
            | Self::ReadForSearch(_)
            | Self::Image(_)
            | Self::Draw(_)
            | Self::Undo(_)
            | Self::Open(_)
            | Self::Look(_)
            | Self::Play { .. }
            | Self::Pause => return None,
        })
    }

    /// The call or the turn that this is about, and what the user has decided.
    pub fn wish(&self) -> Option<(&str, Wish)> {
        match self {
            Self::Approve { call, .. } | Self::ApproveAll { call, .. } => {
                Some((call, Wish::Approve))
            }
            Self::Deny { call, .. } => Some((call, Wish::Deny)),
            Self::Stop { turn } => Some((turn, Wish::Stop)),
            Self::Resume { turn } => Some((turn, Wish::Resume)),
            Self::SignIn
            | Self::LoadOlder { .. }
            | Self::Read(_)
            | Self::ReadForSearch(_)
            | Self::Image(_)
            | Self::Draw(_)
            | Self::Undo(_)
            | Self::Open(_)
            | Self::Look(_)
            | Self::Play { .. }
            | Self::Pause => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{document::Document, sample::Chat};

    /// AHP's own rules say whether an action has worked.
    #[test]
    fn the_host_understands_every_decision() {
        let mut chat = Chat::default();
        chat.prompt("Go");
        let turn = chat.turn().to_owned();
        let mut ids = Vec::new();
        for _ in 0..2 {
            let id = chat.plan("shell");
            chat.ask(&id, "Run x", json!({ "command": "x" }), "Why");
            ids.push(id);
        }
        let mut act = |want: Want| {
            let action = serde_json::to_value(want.action().unwrap()).unwrap();
            chat.act(action);
            let turn = chat.state.active_turn.as_ref();
            let parts = turn.map(|turn| turn.response_parts.clone());
            let calls = parts.unwrap_or_default().into_iter().map(|part| {
                let part = serde_json::to_value(part).unwrap();
                part["toolCall"]["status"].as_str().unwrap().to_owned()
            });
            (calls.collect::<Vec<_>>(), Document::new(&chat.state))
        };
        let (turn_, call) = (turn.clone(), ids[0].clone());
        let (calls, _) = act(Want::Approve { turn: turn_, call });
        assert_eq!(calls, ["running", "pending-confirmation"]);
        let (turn_, call) = (turn.clone(), ids[1].clone());
        let (calls, _) = act(Want::Deny { turn: turn_, call });
        assert_eq!(calls, ["running", "cancelled"]);
        let (_, document) = act(Want::Stop { turn: turn.clone() });
        assert_eq!(document.live_turn(), None);

        chat.prompt("Again");
        chat.fail("connection", "Lost");
        let turn = chat.turn().to_owned();
        let action = Want::Resume { turn: turn.clone() }.action().unwrap();
        chat.act(serde_json::to_value(action).unwrap());
        assert_eq!(Document::new(&chat.state).live_turn(), Some(&*turn));
    }
}
