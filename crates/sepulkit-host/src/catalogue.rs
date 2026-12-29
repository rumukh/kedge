//! Lists that come from the disk: all sessions, and the older turns of one.

use ahp_types::{
    actions::{ChatTurnsLoadedAction, StateAction},
    commands::{FetchTurnsParams, FetchTurnsResult, ListSessionsParams, ListSessionsResult},
    common::JsonObject,
    state::SessionSummary,
};
use sepulkit_link::extension::{self, ListExtra};
use serde::Serialize;

use crate::{
    history::{self, Limit},
    host::Host,
    hub::ConnectionId,
    names,
    rpc::Fault,
    session::summary,
};

/// Answers AHP's `listSessions`. Blocks.
///
/// Most clients want to hear about everything that changes after the list. So they have to keep a
/// place for the answer before they call this.
pub fn list(host: &Host, params: &ListSessionsParams) -> Result<Answer, Fault> {
    let after = params.cursor.as_deref().map(|cursor| {
        let place = cursor.split_once(' ');
        place.ok_or_else(|| Fault::invalid("This cursor isn't from here."))
    });
    let after = after.transpose()?;
    // In this order. A session that's imported or closed in between is in the store's list then.
    let (mut found, is_looking) = host.imports.summaries();
    let open = host.sessions.summaries();
    let listed = host.store.list()?;
    let items = listed.iter().map(|listed| {
        found.remove(&listed.info.id);
        let open = open.get(&listed.info.id).cloned();
        open.unwrap_or_else(|| summary::listed(listed))
    });
    let mut items: Vec<SessionSummary> = items.collect();
    items.extend(found.into_values());
    items.sort_by(|a, b| place(b).cmp(&place(a)));
    if let Some(after) = after {
        items.retain(|summary| place(summary) < after);
    }
    let limit = params
        .limit
        .map(|limit| usize::try_from(limit).unwrap_or(1).max(1));
    let is_cut = limit.is_some_and(|limit| items.len() > limit);
    items.truncate(limit.unwrap_or(usize::MAX));
    let last = items.last().filter(|_| is_cut);
    let list = ListSessionsResult {
        next_cursor: last.map(|last| {
            let (time, uri) = place(last);
            format!("{time} {uri}")
        }),
        items,
    };
    let extra = is_looking.then_some(ListExtra { is_looking });
    let meta = extra.as_ref().and_then(extension::to_meta);
    Ok(Answer { list, meta })
}

/// AHP's own, and what Sepulkit has to say about it.
#[derive(Serialize)]
pub struct Answer {
    #[serde(flatten)]
    list: ListSessionsResult,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    meta: Option<JsonObject>,
}

/// Where a session is in the list, which starts with the latest.
fn place(summary: &SessionSummary) -> (&str, &str) {
    (&summary.modified_at, &summary.resource)
}

/// Answers AHP's `fetchTurns`. The turns go out as an action, but only to the client that wants
/// them: others may have more of the chat, or less. Blocks.
pub fn load_turns(
    host: &Host,
    connection: ConnectionId,
    params: &FetchTurnsParams,
) -> Result<FetchTurnsResult, Fault> {
    let channel = &params.channel;
    let talk = names::talk(channel);
    let talk =
        talk.ok_or_else(|| Fault::invalid(format!("This isn't the URI of a chat: {channel}")))?;
    let reader = talk.read(&host.store)?;
    let known = host.hub.oldest_turn(connection, channel);
    let oldest = known.as_ref().map(|known| known.turn.as_ref());
    let has_changed = || {
        // The client has asked before it got a new state. There would be a hole.
        let message = "You have other turns now, so take the cursor that came with them.";
        Fault::too_late(message)
    };
    let before = match (&params.cursor, oldest) {
        (_, Some(None)) => return Err(has_changed()),
        (Some(cursor), oldest) => {
            let turn = history::read_cursor(cursor);
            let turn = turn.ok_or_else(|| Fault::invalid("This cursor isn't from here."))?;
            if let Some(Some(Some(oldest))) = oldest
                && names::prompt_id(oldest) != turn
            {
                return Err(has_changed());
            }
            turn
        }
        (None, Some(Some(Some(turn)))) => names::prompt_id(turn),
        (None, Some(Some(None))) => return Ok(FetchTurnsResult {}),
        (None, None) => {
            let message = "Sepulkit doesn't know which turns you have. Send the cursor, too.";
            return Err(Fault::invalid(message));
        }
    };
    let page = history::page(&reader, talk, Some(before), Limit::PAGE)?;
    let Some(oldest) = page.turns.first().map(|turn| turn.id.clone()) else {
        return match params.cursor {
            // There's always something behind the ones we give out.
            Some(_) => Err(Fault::invalid("This cursor isn't from here.")),
            None => Ok(FetchTurnsResult {}),
        };
    };
    let cursor = page.cursor();
    let loaded = StateAction::ChatTurnsLoaded(ChatTurnsLoadedAction {
        turns: page.turns,
        turns_next_cursor: cursor,
    });
    let hub = &host.hub;
    match hub.add_older_turns(connection, channel, known.as_ref(), oldest, &loaded) {
        true => Ok(FetchTurnsResult {}),
        false => Err(has_changed()),
    }
}
