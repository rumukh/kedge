//! The other chats of a session: what its sub-agents did, and what the user has left behind by
//! going back to an earlier prompt.
//!
//! Only imported sessions have them. Nobody can write to them, so they come from the disk, without
//! the thread of their session. When an import has more of one, whoever has it open gets it anew.

use std::sync::Arc;

use ahp_types::{
    errors::ahp_error_codes as ahp,
    state::{ChatInteractivity, ChatOrigin, ChatState, SessionStatus, Snapshot, SnapshotState},
};
use sepulkit_core::id::SessionId;
use sepulkit_store::{Branch, Origin};

use crate::{
    content::Talk,
    history::{self, Limit},
    host::Host,
    hub::ConnectionId,
    names,
    rpc::Fault,
    session::{Subscriber, summary},
};

/// The chat without its turns. `name` is the one of the session.
pub fn show(name: &str, branch: &Branch) -> ChatState {
    let main = || names::chat_uri(name);
    let origin = match branch.origin {
        Origin::Agent {
            call: Some(call),
            caller,
        } => Some(ChatOrigin::Tool {
            chat: caller.map_or_else(main, |caller| names::branch_uri(name, caller)),
            tool_call_id: call.to_string(),
        }),
        Origin::Left { after: Some(turn) } => Some(ChatOrigin::Fork {
            chat: main(),
            turn_id: turn.to_string(),
        }),
        Origin::Agent { call: None, .. } | Origin::Left { after: None } => None,
    };
    let status = SessionStatus::Idle | SessionStatus::IsRead;
    let changed = names::time(branch.changed);
    let uri = names::branch_uri(name, branch.id);
    ChatState {
        origin,
        interactivity: Some(ChatInteractivity::ReadOnly),
        ..summary::chat(uri, &branch.title, status.bits(), changed)
    }
}

/// Sends the state of such a chat, with as many of its newest turns as the client wants.
pub fn subscribe(
    host: &Arc<Host>,
    connection: ConnectionId,
    (name, branch): (&str, SessionId),
    turns: Option<usize>,
    to: Subscriber,
) {
    let uri = names::branch_uri(name, branch);
    let Some(place) = host.hub.attach(connection, &uri) else {
        return;
    };
    let (host, name) = (host.clone(), name.to_owned());
    host.clone()
        .work
        .spawn_blocking(move || match read(&host, &name, branch, turns) {
            Ok(chat) => {
                let oldest = chat.turns.first().map(|turn| turn.id.clone());
                host.hub.set_oldest_turn(&place, &uri, oldest);
                let snapshot = Snapshot {
                    resource: uri,
                    state: SnapshotState::Chat(Box::new(chat)),
                    from_seq: i64::try_from(place.number).unwrap_or(i64::MAX),
                };
                to.send(snapshot, place);
            }
            Err(fault) => {
                host.hub.withdraw(connection, &uri);
                drop(place);
                to.refuse(fault);
            }
        });
}

fn read(
    host: &Host,
    name: &str,
    branch: SessionId,
    turns: Option<usize>,
) -> Result<ChatState, Fault> {
    let session = names::session_id(name);
    let known = host.store.read(session)?.branches()?;
    let known = known.iter().find(|known| known.id == branch);
    let known =
        known.ok_or_else(|| Fault::new(ahp::NOT_FOUND, "This session has no such chat."))?;
    let talk = Talk {
        session,
        branch: Some(branch),
    };
    let limit = turns.map_or(Limit::EVERYTHING, |turns| Limit {
        turns: turns.max(1),
        ..Limit::PAGE
    });
    let page = history::page(&talk.read(&host.store)?, talk, None, limit)?;
    let mut chat = show(name, known);
    chat.turns_next_cursor = page.cursor();
    chat.turns = page.turns;
    Ok(chat)
}
