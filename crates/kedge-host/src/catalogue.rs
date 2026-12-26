//! Lists that come from the disk: all sessions, and the older turns of one.

use ahp_types::{
    actions::{ChatTurnsLoadedAction, StateAction},
    commands::{FetchTurnsParams, FetchTurnsResult, ListSessionsParams, ListSessionsResult},
    state::SessionSummary,
};

use crate::{
    history::{self, Limit},
    host::Host,
    hub::ConnectionId,
    names::{self, Channel},
    rpc::Fault,
    session::summary,
};

/// Answers AHP's `listSessions`. Blocks.
pub fn list(host: &Host, params: &ListSessionsParams) -> Result<ListSessionsResult, Fault> {
    let after = params.cursor.as_deref().map(|cursor| {
        let place = cursor.split_once(' ');
        place.ok_or_else(|| Fault::invalid("This cursor isn't from here."))
    });
    let after = after.transpose()?;
    // First these. A session that's closed in between is in the store's list then.
    let open = host.sessions.summaries();
    let listed = host.store.list()?;
    let items = listed.iter().map(|listed| {
        let open = open.get(&listed.info.id).cloned();
        open.unwrap_or_else(|| summary::listed(listed))
    });
    let mut items: Vec<SessionSummary> = items.collect();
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
    Ok(ListSessionsResult {
        next_cursor: last.map(|last| {
            let (time, uri) = place(last);
            format!("{time} {uri}")
        }),
        items,
    })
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
    let Some(Channel::Chat(name)) = Channel::parse(channel) else {
        return Err(Fault::invalid(format!(
            "This isn't the URI of a chat: {channel}"
        )));
    };
    let id = names::session_id(name);
    let reader = host.store.read(id)?;
    let before = match &params.cursor {
        Some(cursor) => {
            let turn = history::read_cursor(cursor);
            turn.ok_or_else(|| Fault::invalid("This cursor isn't from here."))?
        }
        None => match host.hub.oldest_turn(connection, channel) {
            Some(turn) => names::prompt_id(&turn),
            None => return Ok(FetchTurnsResult {}),
        },
    };
    let page = history::page(&reader, id, before, Limit::PAGE)?;
    let Some(oldest) = page.turns.first().map(|turn| turn.id.clone()) else {
        return match params.cursor {
            // There's always something behind the ones we give out.
            Some(_) => Err(Fault::invalid("This cursor isn't from here.")),
            None => Ok(FetchTurnsResult {}),
        };
    };
    let cursor = page.has_older.then(|| history::cursor(&oldest));
    host.hub.set_oldest_turn(connection, channel, Some(oldest));
    let loaded = StateAction::ChatTurnsLoaded(ChatTurnsLoadedAction {
        turns: page.turns,
        turns_next_cursor: cursor,
    });
    host.hub.publish_to(connection, channel, &loaded);
    Ok(FetchTurnsResult {})
}
