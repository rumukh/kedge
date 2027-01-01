//! What a device has set going ends when it may not do that any more.
//!
//! Its prompts, its approvals, the turns that it has started and the jobs that still wait for a
//! session all have a [`GrantId`]. [`Devices::check`](crate::devices::Devices::check) says whether
//! that still counts. It does so from the memory, so no slow disk keeps a lost device alive. Every
//! session looks at it before each job, and before it goes on after it was opened. So nothing of it
//! starts any more, not even if the host dies right after the device was locked out.
//!
//! What's in here only makes all sessions look at once, and finds out what it was.

use std::{collections::HashSet, sync::Arc, time::Duration};

use sepulkit_core::id::{GrantId, SessionId};
use sepulkit_link::devices::TakenBack;
use sepulkit_store::StoreError;
use tokio::{
    sync::mpsc::unbounded_channel,
    time::{Instant, timeout_at},
};

use crate::{
    host::Host,
    session::{Job, summary::Marks},
};

/// How long the user waits for sessions that are busy with something else.
const PATIENCE: Duration = Duration::from_secs(5);

/// Ends everything that was set going with this grant, and says what that was. The grant has to be
/// gone from the list of devices already.
pub async fn take_back(host: &Arc<Host>, grant: GrantId) -> TakenBack {
    let until = Instant::now() + PATIENCE;
    let mut taken = TakenBack {
        sign_in: host.end_lost_sign_in().await,
        change: host.handover.take_back(host, grant),
        ..TakenBack::default()
    };
    // Nobody knows what the device has asked of these. If an extension still needs one, it starts it again.
    host.extensions.all.stop_running(None);
    // They hear of it before any session says that a run has ended. But the disk may be slow, and nothing that runs waits
    // for that.
    let automations = host.automations.take_back(grant);
    // If the release has just arrived, the change is already in there.
    taken.update = host.updates.take_back(grant) && taken.change.is_none();
    let (answer, mut answers) = unbounded_channel();
    let ask = |session: SessionId| {
        let answer = answer.clone();
        let job = Job::TakeBack { grant, answer };
        host.sessions.send(host, session, job);
    };
    // These come first, because something may be running there.
    let mut asked: HashSet<SessionId> = host.sessions.ids().into_iter().collect();
    asked.iter().copied().for_each(ask);
    let here = host.clone();
    let look = host.work.spawn_blocking(move || find_others(&here, grant));
    match timeout_at(until, look).await {
        Ok(Ok(Ok(others))) => {
            let new = others.into_iter().filter(|it| asked.insert(*it));
            new.for_each(ask);
        }
        // They still find out when somebody opens them.
        problem => {
            tracing::error!(?problem, "couldn't look for sessions of a lost device");
            taken.busy += 1;
        }
    }
    let here = host.clone();
    (host.work).spawn_blocking(move || here.forget_lost_allow_all(grant));
    // From now on, only the sessions have it. If one crashes, nobody waits for that one.
    drop(answer);

    let mut left = asked.len();
    while let Ok(Some(found)) = timeout_at(until, answers.recv()).await {
        match found {
            Ok(found) => {
                taken.sessions.extend(found);
                left -= 1;
            }
            Err(error) => tracing::warn!(%error, "a session can't say what a lost device did"),
        }
    }
    taken.busy += u32::try_from(left).unwrap_or(u32::MAX);
    match timeout_at(until, automations).await {
        Ok(automations) => taken.automations = automations,
        // It counts all the same, and before each start, they look at the right.
        Err(_) => tracing::error!("the automations are busy, so nobody knows what a device lost"),
    }
    taken.sessions.sort_by(|a, b| a.session.cmp(&b.session));
    taken
}

/// Sessions that aren't open but have something of it, or could have. Blocks.
fn find_others(host: &Host, grant: GrantId) -> Result<Vec<SessionId>, StoreError> {
    // Right after the start, not all of these are open yet.
    let mut found = host.store.unfinished()?;
    for listed in host.store.list()? {
        let allow_all = Marks::of(&listed.info).allow_all;
        let has_allowed = allow_all.is_some_and(|said| said.by == Some(grant));
        if has_allowed || listed.info.grants.contains(&grant) {
            found.push(listed.info.id);
        }
    }
    Ok(found)
}
