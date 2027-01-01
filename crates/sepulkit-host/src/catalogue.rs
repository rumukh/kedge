//! Lists that come from the disk: all sessions, and the older turns and the calls of one.

use ahp_types::{
    actions::{ChatTurnsLoadedAction, StateAction},
    commands::{FetchTurnsParams, FetchTurnsResult, ListSessionsParams, ListSessionsResult},
    common::{JsonObject, ROOT_RESOURCE_URI},
    notifications::{PartialSessionSummary, SessionSummaryChangedParams},
    state::SessionSummary,
};
use sepulkit_core::id::ExecutionId;
use sepulkit_link::extension::{
    self, FindCalls, FindPrompts, FoundCall, FoundCalls, FoundPrompts, ListExtra, SessionExtra,
};
use sepulkit_store::{Listed, SessionInfo};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    content::{Content, Talk},
    history::{self, Limit},
    host::Host,
    hub::ConnectionId,
    names,
    rpc::Fault,
    said,
    session::summary::{self, Marks},
};

/// So many calls fit into one answer.
const MOST_CALLS: usize = 1_000;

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
        let add = |marks: &Marks, extra: &mut SessionExtra| host.show_allow_all_in(marks, extra);
        open.unwrap_or_else(|| summary::listed_with(listed, add))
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

/// Tells clients about a session that's closed. Something else may count there, because it goes by the runs of an
/// automation.
pub fn tell_allowed(host: &Host, info: SessionInfo) {
    let listed = Listed {
        info,
        damaged: None,
    };
    let add = |marks: &Marks, extra: &mut SessionExtra| host.show_allow_all_in(marks, extra);
    let summary = summary::listed_with(&listed, add);
    let params = SessionSummaryChangedParams {
        channel: ROOT_RESOURCE_URI.into(),
        session: summary.resource,
        changes: PartialSessionSummary {
            // Nothing would stand for no change.
            meta: Some(summary.meta.unwrap_or_default()),
            ..PartialSessionSummary::default()
        },
    };
    let hub = &host.hub;
    hub.notify(ROOT_RESOURCE_URI, "root/sessionSummaryChanged", &params);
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
    let talk = talk(channel)?;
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

/// Answers [`FIND_CALLS`](extension::FIND_CALLS). Blocks.
pub fn find_calls(host: &Host, params: &FindCalls) -> Result<FoundCalls, Fault> {
    let talk = talk(&params.channel)?;
    let end = params.id_ends_with.as_deref().map(str::to_ascii_lowercase);
    let before = params.before.as_deref().map(|id| {
        let call = Uuid::try_parse(id).map(ExecutionId);
        call.map_err(|_| Fault::invalid(format!("This isn't the ID of a call: {id}")))
    });
    let most = usize::try_from(params.most).unwrap_or(usize::MAX);
    let reader = talk.read(&host.store)?;
    let calls = reader.calls(end.as_deref(), before.transpose()?, most.min(MOST_CALLS))?;
    let calls = calls.into_iter().map(|call| FoundCall {
        id: call.id.to_string(),
        title: call.title,
        ended_at: names::time(call.ended),
        output: Content::Output {
            talk,
            call: call.id,
        }
        .uri(),
        input: call.turn.map(|turn| {
            let call = call.id;
            Content::Input { talk, turn, call }.uri()
        }),
    });
    Ok(FoundCalls {
        calls: calls.collect(),
    })
}

/// Answers [`FIND_PROMPTS`](extension::FIND_PROMPTS). Blocks.
pub fn find_prompts(host: &Host, params: &FindPrompts) -> Result<FoundPrompts, Fault> {
    let reader = talk(&params.channel)?.read(&host.store)?;
    // If several turns end like that, it's better to have too many.
    let starts = |end: &Option<String>| match end {
        Some(end) => reader.starts_of_turns(&end.to_ascii_lowercase()),
        None => Ok(Some((0, i64::MAX))),
    };
    let (first, last) = (starts(&params.first)?, starts(&params.last)?);
    Ok(match first.zip(last) {
        Some(((first, _), (_, last))) => said::find_prompts(&reader, first..=last)?,
        None => FoundPrompts::default(),
    })
}

fn talk(chat: &str) -> Result<Talk, Fault> {
    let talk = names::talk(chat);
    talk.ok_or_else(|| Fault::invalid(format!("This isn't the URI of a chat: {chat}")))
}
