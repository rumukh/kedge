//! What needs the user, see [`sepulkit_link::attention`].
//!
//! Each session says it about itself, and everyone hears of it a bit later: what the user sees or
//! answers at once isn't worth waking a phone. Sessions that nobody has opened since the start can't
//! say anything, so the host looks at them once.

use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ahp_types::{
    common::StringOrMarkdown,
    state::{
        ActiveTurn, ErrorResponsePart, ResponsePart, SessionStatus, SessionSummary, Snapshot,
        ToolCallState, Turn, TurnState,
    },
};
use sepulkit_core::id::SessionId;
use sepulkit_link::{
    attention::{Attention, MOST_NEEDS, Need, NeedKind},
    extension::{self, SessionExtra},
};
use sepulkit_store::{Listed, StoreError};
use tokio::time::sleep;

use crate::{
    host::Host,
    hub::{ConnectionId, Hub, Place},
    session::summary::{self, Marks, Unseen},
    shared::Needs,
    show,
};

/// How long everyone waits after the first change. Not after the last one, because with many agents
/// at work, there may always be another one.
const PAUSE: Duration = Duration::from_secs(2);

/// In characters. A notification doesn't show more.
const LONGEST_TEXT: usize = 300;

/// So many sessions are looked at after the start. Some of them turn out to need nobody.
const MOST_LOOKS: usize = 5 * MOST_NEEDS;

pub struct Notices {
    shown: Needs,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    /// What each session has said last. As long as the host doesn't know all of them, those that
    /// need nobody are in here, too, so that nothing older takes their place.
    needs: HashMap<SessionId, Option<Need>>,
    is_complete: bool,
    /// Whether somebody is about to tell everyone.
    is_due: bool,
}

impl Notices {
    pub fn new() -> Self {
        Self {
            shown: Needs::new(Attention::default()),
            inner: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId) -> Option<(Snapshot, Place)> {
        self.shown.attach(hub, connection)
    }

    /// For a client that comes back.
    pub fn catch_up(&self, hub: &Hub, connection: ConnectionId) {
        self.shown.catch_up(hub, connection);
    }

    /// From now on, this is what the session needs the user for. Never waits.
    pub fn set(&self, host: &Arc<Host>, session: SessionId, need: Option<Need>) {
        let mut inner = self.lock();
        let known = match need {
            None if inner.is_complete => inner.needs.remove(&session).flatten(),
            _ => inner.needs.insert(session, need.clone()).flatten(),
        };
        if known == need || !inner.is_complete || inner.is_due {
            return;
        }
        inner.is_due = true;
        let host = host.clone();
        host.clone().work.spawn(async move {
            sleep(PAUSE).await;
            host.notices.tell(&host.hub);
        });
    }

    fn tell(&self, hub: &Hub) {
        let mut inner = self.lock();
        inner.is_due = false;
        let mut needs: Vec<Need> = inner.needs.values().flatten().cloned().collect();
        needs.sort_by_key(|need| (need.kind, Reverse(need.at.clone())));
        needs.truncate(MOST_NEEDS);
        // With the lock, so that nothing older comes after this.
        let is_complete = inner.is_complete;
        self.shown.set(hub, Attention { needs, is_complete });
    }

    /// Looks at the sessions that haven't said anything since the start. Until that's done, nobody
    /// knows whether something is over. Blocks.
    pub fn complete(&self, host: &Host) {
        let listed = host.store.list().unwrap_or_else(|error| {
            tracing::error!(%error, "couldn't find out which sessions need the user");
            Vec::new()
        });
        // There may be thousands of them, so what's most urgent has to come first here, too.
        let known = listed.iter().filter(|listed| listed.damaged.is_none());
        let mut waiting: Vec<(NeedKind, &Listed)> = known
            .filter_map(|listed| Some((kind(summary::listed(&host.chats, listed).status)?, listed)))
            .collect();
        waiting.sort_by_key(|(kind, listed)| (*kind, Reverse(listed.info.changed)));
        let mut found = 0;
        for (_, listed) in waiting.into_iter().take(MOST_LOOKS) {
            if found == MOST_NEEDS || host.stop.is_cancelled() {
                break;
            }
            let need = need_of(host, listed).unwrap_or_else(|error| {
                tracing::warn!(session = %listed.info.id, %error, "couldn't read a session");
                None
            });
            found += usize::from(need.is_some());
            // Whatever it has said itself in the meantime is newer.
            self.lock().needs.entry(listed.info.id).or_insert(need);
        }
        let mut inner = self.lock();
        inner.is_complete = true;
        inner.needs.retain(|_, need| need.is_some());
        drop(inner);
        self.tell(&host.hub);
    }
}

/// Why somebody should look at a session with this status. `None` if nobody has to.
fn kind(status: u32) -> Option<NeedKind> {
    let status = SessionStatus(status);
    let is = |bit| status.contains(bit);
    if is(SessionStatus::InputNeeded) {
        return Some(NeedKind::Asks);
    }
    if is(SessionStatus::InProgress) || is(SessionStatus::IsRead) || is(SessionStatus::IsArchived) {
        return None;
    }
    Some(match is(SessionStatus::Error) {
        true => NeedKind::Failed,
        false => NeedKind::Done,
    })
}

/// The one of a session that isn't open. Asks the disk.
fn need_of(host: &Host, listed: &Listed) -> Result<Option<Need>, StoreError> {
    let id = listed.info.id;
    let reader = host.store.read(id)?;
    let head = reader.heads(None, 1)?.pop();
    let Some(turn) = head.map(|head| reader.turn(head.id)).transpose()?.flatten() else {
        return Ok(None);
    };
    let summary = summary::listed(&host.chats, listed);
    let unseen = Marks::of(&listed.info).unseen;
    Ok(match turn.head.ended {
        Some(_) => {
            let turn = show::turn(id.into(), &turn);
            need(&summary, Some(&turn), None, unseen.as_ref())
        }
        None => {
            let turn = show::active_turn(id.into(), &turn);
            need(&summary, None, Some(&turn), unseen.as_ref())
        }
    })
}

/// What a session needs the user for. That's about its last turn, or about the one that's running. But if
/// that's from an automation that has said nothing new, or that waits for the network, it's still about what
/// they hadn't seen before.
pub fn need(
    summary: &SessionSummary,
    last: Option<&Turn>,
    running: Option<&ActiveTurn>,
    unseen: Option<&Unseen>,
) -> Option<Need> {
    let kind = kind(summary.status);
    let is_archived = SessionStatus(summary.status).contains(SessionStatus::IsArchived);
    let says_nothing = |unseen: &Unseen| match kind {
        None | Some(NeedKind::Done) => true,
        Some(NeedKind::Failed) => unseen.is_outage,
        Some(NeedKind::Asks) => false,
    };
    if let Some(unseen) = unseen.filter(|it| !is_archived && says_nothing(it)) {
        return unseen.need.clone();
    }
    let kind = kind?;
    let extra = extension::from_meta::<SessionExtra>(summary.meta.as_ref());
    // Either something still runs in the background, and the agent will say how that has ended. Or it's
    // another agent that waits for this one.
    if kind == NeedKind::Done && extra.is_some_and(|it| it.will_go_on() || it.for_agents) {
        return None;
    }
    let (id, at, text) = match kind {
        NeedKind::Asks => {
            // If there are several, the last one is the newest.
            let parts = running?.response_parts.iter().rev();
            let mut questions = parts.filter_map(|part| match part {
                ResponsePart::ToolCall(call) => match &call.tool_call {
                    ToolCallState::PendingConfirmation(call) => Some(call),
                    _ => None,
                },
                _ => None,
            });
            let question = questions.next()?;
            let text = match &question.invocation_message {
                StringOrMarkdown::Plain(text) => text,
                StringOrMarkdown::Markdown { markdown } => markdown,
            };
            let id = question.tool_call_id.clone();
            (id, summary.modified_at.clone(), text.as_str())
        }
        NeedKind::Failed | NeedKind::Done => {
            let turn = last?;
            // Whoever stops an agent knows that it isn't working any more.
            if turn.state == TurnState::Cancelled {
                return None;
            }
            // The same turn can go on and fail again.
            let id = format!("{} {}", turn.id, turn.duration.unwrap_or_default());
            let mut parts = turn.response_parts.iter().rev();
            let text = parts.find_map(|part| match (kind, part) {
                (NeedKind::Failed, ResponsePart::Error(ErrorResponsePart { error, .. })) => {
                    Some(error.message.as_str())
                }
                (NeedKind::Done, ResponsePart::Markdown(text)) => Some(text.content.as_str()),
                _ => None,
            });
            (id, summary.modified_at.clone(), text.unwrap_or_default())
        }
    };
    let text = text.trim();
    let end = text.char_indices().nth(LONGEST_TEXT).map(|(end, _)| end);
    Some(Need {
        session: summary.resource.clone(),
        title: summary.title.clone(),
        kind,
        id,
        at,
        text: text[..end.unwrap_or(text.len())].to_owned(),
        is_cut: end.is_some(),
    })
}
