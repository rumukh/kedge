//! What agents have cost, for extensions that show it.

use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use kedge_core::{agent::TurnHead, id::SessionId, message::CostUnit, time::Timestamp};
use kedge_extensions::Cost;
use kedge_link::files;
use kedge_store::{Listed, Store, StoreError};

use crate::session::summary;

/// An extension has all of them in its memory.
const MOST: usize = 10_000;

/// How many turns are read at once.
const PAGE: usize = 100;

/// Remembers what it has read about each session until something changes there, because a panel may
/// want to know it every two seconds.
#[derive(Default)]
pub struct Costs(Mutex<HashMap<SessionId, Known>>);

struct Known {
    changed: Timestamp,
    /// Nobody has looked for older ones.
    since: Timestamp,
    costs: Vec<Cost>,
}

impl Costs {
    /// The newest first. Turns that are still running are missing. Waits for the disk.
    pub fn since(&self, store: &Store, since: Timestamp) -> Result<Vec<Cost>, StoreError> {
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut sessions = store.list()?;
        sessions.retain(|it| it.damaged.is_none() && it.info.changed >= since);
        let mut all = Vec::new();
        let mut still_known = HashMap::new();
        for session in &sessions {
            let (id, changed) = (session.info.id, session.info.changed);
            let before = known.remove(&id);
            let before = before.filter(|it| it.changed == changed && it.since <= since);
            let now = match before.map_or_else(|| read(store, session, since), Ok) {
                Ok(now) => now,
                Err(error) => {
                    // The others are still worth knowing.
                    tracing::warn!(session = %id, %error, "can't find out what a session has cost");
                    continue;
                }
            };
            let costs = now.costs.iter().filter(|cost| cost.time >= since.0);
            all.extend(costs.cloned());
            still_known.insert(id, now);
        }
        *known = still_known;
        all.sort_by_key(|cost| Reverse(cost.time));
        all.truncate(MOST);
        Ok(all)
    }
}

fn read(store: &Store, session: &Listed, since: Timestamp) -> Result<Known, StoreError> {
    let reader = store.read(session.info.id)?;
    let project = summary::listed(session).project;
    let project = project.and_then(|project| files::path(&project.uri));
    let project = project.unwrap_or_default().to_string_lossy().into_owned();
    let id = session.info.id.to_string();
    let mut costs = Vec::new();
    let mut before = None;
    loop {
        let heads = reader.heads(before, PAGE)?;
        let Some(oldest) = heads.first() else { break };
        before = Some(oldest.id);
        costs.extend(heads.iter().filter_map(|head| {
            let credits = credits(head).filter(|_| head.started >= since)?;
            Some(Cost {
                time: head.started.0,
                model: head.model.clone(),
                credits,
                project: project.clone(),
                session: id.clone(),
            })
        }));
        if oldest.started < since {
            break;
        }
    }
    Ok(Known {
        changed: session.info.changed,
        since,
        costs,
    })
}

fn credits(head: &TurnHead) -> Option<f64> {
    head.ended.as_ref()?;
    let cost = head.usage.cost?;
    match cost.unit {
        CostUnit::CopilotAiCredit => Some(cost.nanos as f64 / 1e9),
    }
}
