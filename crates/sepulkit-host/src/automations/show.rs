//! Automations the way clients see them: AHP's `ahp-automations://` and `ahp-automation-run:`.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{
        AutomationRemovedAction, AutomationRunLifecycleChangedAction,
        AutomationRunPrimarySessionChangedAction, AutomationRunSessionSetAction,
        AutomationSetAction, StateAction,
    },
    state::{
        AutomationCancelledRunLifecycle, AutomationCompletedRunLifecycle, AutomationEntry,
        AutomationFailedRunLifecycle, AutomationManualRunOrigin, AutomationOperation,
        AutomationPendingRunLifecycle, AutomationRunLifecycle, AutomationRunOrigin,
        AutomationRunState, AutomationRunSummary, AutomationRunningRunLifecycle, AutomationState,
        AutomationTriggeredRunOrigin, ErrorInfo, Snapshot, SnapshotState,
    },
};
use jiff::{Timestamp, ToSpan as _};
use sepulkit_core::message::{Cost, CostUnit};
use sepulkit_link::{
    automations::{AUTOMATIONS, EntryExtra, LeftOut, LostSession, RunExtra},
    extension::{self, to_meta},
    files,
};
use serde_json::Map;
use tokio::sync::watch;
use uuid::Uuid;

use super::machine::{Automation, Cause, End, Ended, Run, Why};
use crate::{
    connection::no_channel,
    host::Host,
    hub::{ConnectionId, Hub},
    names,
    session::{Subscriber, allow_all::Kind},
    show,
};

/// How many days are a month.
const MONTH: i32 = 30;

/// An automation with all of its runs.
#[derive(Clone, PartialEq)]
struct Shown {
    entry: AutomationEntry,
    runs: Vec<AutomationRunState>,
}

/// What clients know.
#[derive(Default)]
pub struct Catalogue {
    /// Whoever holds the lock is the owner of these channels.
    shown: Mutex<Vec<Shown>>,
    /// Whether the host has read them. That takes a moment after its start.
    is_there: watch::Sender<bool>,
}

/// If the host can't read them, something is wrong with the disk. Agents don't stand still for longer than
/// this because of that.
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// Gives a client the list of all automations, or the state of this run. Right after the start of the host,
/// this waits until it has read them, so that nobody thinks there are none.
pub fn subscribe(host: &Arc<Host>, connection: ConnectionId, run: Option<Uuid>, to: Subscriber) {
    let shown = &host.automations.shown;
    if *shown.is_there.borrow() {
        return shown.attach(&host.hub, connection, run, to);
    }
    let (mut is_there, here) = (shown.is_there.subscribe(), host.clone());
    host.work.spawn(async move {
        if is_there.wait_for(|is_there| *is_there).await.is_ok() {
            let shown = &here.automations.shown;
            shown.attach(&here.hub, connection, run, to);
        }
    });
}

impl Catalogue {
    fn lock(&self) -> MutexGuard<'_, Vec<Shown>> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until the host has read them, if it has only just started.
    pub fn wait(&self) {
        let start = Instant::now();
        while !*self.is_there.borrow() && start.elapsed() < LONGEST_WAIT {
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The same for whoever needs them in any case.
    pub async fn ready(&self) {
        let mut is_there = self.is_there.subscribe();
        // It can't fail, because whoever says so is right here.
        let _ = is_there.wait_for(|is_there| *is_there).await;
    }

    fn attach(&self, hub: &Arc<Hub>, connection: ConnectionId, run: Option<Uuid>, to: Subscriber) {
        let shown = self.lock();
        let (channel, state) = match run {
            None => {
                let entries = shown.iter().map(|it| it.entry.clone()).collect();
                let meta = None;
                let state = Box::new(AutomationState { entries, meta });
                (AUTOMATIONS.into(), SnapshotState::Automations(state))
            }
            Some(run) => {
                let uri = names::run_uri(run);
                let mut runs = shown.iter().flat_map(|it| &it.runs);
                let Some(run) = runs.find(|run| run.resource == uri) else {
                    return to.refuse(no_channel());
                };
                (uri, SnapshotState::AutomationRun(Box::new(run.clone())))
            }
        };
        let Some(place) = hub.attach(connection, &channel) else {
            return;
        };
        let snapshot = Snapshot {
            resource: channel,
            state,
            from_seq: i64::try_from(place.number).unwrap_or(i64::MAX),
        };
        drop(shown);
        to.send(snapshot, place);
    }

    /// All of them. Blocks if the host has only just started, so that nobody thinks there are none.
    pub fn all(&self) -> Vec<AutomationEntry> {
        self.wait();
        self.lock().iter().map(|it| it.entry.clone()).collect()
    }

    pub fn find(&self, id: &str) -> Option<AutomationEntry> {
        let uri = names::automation_uri(id);
        let shown = self.lock();
        let found = shown.iter().find(|it| it.entry.resource == uri);
        found.map(|it| it.entry.clone())
    }

    /// Tells everyone what's different now.
    pub fn update(&self, hub: &Hub, all: &[Automation], now: Timestamp) {
        let mut shown = self.lock();
        let new = all.iter().filter(|it| it.is_visible()).map(|it| Shown {
            entry: entry(it, all, now),
            runs: it.runs.iter().map(|run| state(it, run)).collect(),
        });
        let new: Vec<Shown> = new.collect();
        for old in shown.iter() {
            let resource = old.entry.resource.clone();
            let current = new.iter().find(|it| it.entry.resource == resource);
            let runs = current.map(|it| it.runs.as_slice()).unwrap_or_default();
            for before in &old.runs {
                match runs.iter().find(|run| run.resource == before.resource) {
                    Some(run) => tell_run(hub, before, run),
                    None => hub.close(&before.resource),
                }
            }
            if current.is_none() {
                let removed = AutomationRemovedAction { resource };
                hub.publish(AUTOMATIONS, &StateAction::AutomationRemoved(removed), None);
            }
        }
        for it in &new {
            let resource = &it.entry.resource;
            let before = shown.iter().find(|old| old.entry.resource == *resource);
            if before.is_none_or(|old| old.entry != it.entry) {
                let automation = it.entry.clone();
                let set = Box::new(AutomationSetAction { automation });
                let set = StateAction::AutomationSet(set);
                hub.publish_all_about(resource, AUTOMATIONS, &set);
            }
        }
        *shown = new;
        drop(shown);
        self.is_there
            .send_if_modified(|is_there| !std::mem::replace(is_there, true));
    }
}

fn tell_run(hub: &Hub, before: &AutomationRunState, now: &AutomationRunState) {
    let tell = |action| hub.publish(&now.resource, &action, None);
    for session in &now.sessions {
        if !before.sessions.contains(session) {
            let session = session.clone();
            let set = AutomationRunSessionSetAction { session };
            tell(StateAction::AutomationRunSessionSet(set));
        }
    }
    if before.primary_session != now.primary_session {
        let primary_session = now.primary_session.clone();
        let changed = AutomationRunPrimarySessionChangedAction { primary_session };
        tell(StateAction::AutomationRunPrimarySessionChanged(changed));
    }
    if before.lifecycle != now.lifecycle {
        let lifecycle = now.lifecycle.clone();
        let changed = Box::new(AutomationRunLifecycleChangedAction { lifecycle });
        tell(StateAction::AutomationRunLifecycleChanged(changed));
    }
}

fn entry(it: &Automation, all: &[Automation], now: Timestamp) -> AutomationEntry {
    let plan = it.plan.as_ref();
    let payer = it.payer.as_ref();
    let payer = payer.and_then(|payer| all.iter().find(|it| it.id == payer.automation));
    // What it leaves out today doesn't matter to anybody.
    let after = match it.reached_limit(now) {
        Some(limit) => limit.until.checked_sub(1.second()).unwrap_or(now),
        None => it.settled,
    };
    let next = plan.filter(|_| it.definition.enabled);
    let next = next.and_then(|plan| match it.only_time {
        Some(only) => Some(only).filter(|only| *only > it.settled),
        None => plan.next(after.max(it.settled)),
    });
    let has_limit = |it: &ahp_types::state::AutomationDisableCondition| {
        matches!(
            it,
            ahp_types::state::AutomationDisableCondition::AfterRuns(_)
        )
    };
    let mut conditions = it.definition.disable_conditions.iter().flatten();
    let left_out = it.left_out.as_ref().map(|it| LeftOut {
        count: it.count,
        last: time(it.last),
        why: it.why,
    });
    let today = plan.map(|plan| plan.day(now));
    let month = today.and_then(|today| today.checked_sub(MONTH.days()).ok());
    let of_month = month.map_or(0, |start| {
        let days = it.costs.iter().filter(|(day, _)| **day > start);
        days.map(|(_, cost)| cost).sum()
    });
    let mut estimated = it.estimated.iter();
    let is_estimate = month.is_some_and(|start| estimated.any(|day| *day > start));
    let is_estimate_today = today.is_some_and(|today| it.estimated.contains(&today));
    // If it goes on in a session of the user, that's where this is.
    let runs = Some(it.as_runs()).filter(|runs| runs.kind != Kind::Over);
    let said = runs.and_then(|runs| runs.allow_all.next());
    AutomationEntry {
        resource: names::automation_uri(&it.id),
        definition: it.definition.clone(),
        next_run_at: next.map(time),
        run_count: conditions.any(has_limit).then_some(it.admitted),
        runs: it.runs.iter().map(|run| summary(it, run)).collect(),
        runs_next_cursor: None,
        operations: vec![
            AutomationOperation::Update,
            AutomationOperation::Remove,
            AutomationOperation::Run,
        ],
        customizations: None,
        created_at: time(it.created),
        modified_at: time(it.modified),
        meta: to_meta(&EntryExtra {
            set_up_in: it.from.clone(),
            problem: it.problem.clone(),
            looked_at: it.looked.map(time),
            left_out,
            cost_of_day: cost(it.cost_of_day(now), is_estimate_today),
            cost_of_month: cost(of_month, is_estimate),
            is_at_limit: it.is_held_up(now),
            paid_by: payer.map(|it| it.definition.title.clone()),
            only_time: it.only_time.map(time),
            allows_all: said.map(|said| said.on),
            only_session: it.only_session().map(names::session_uri),
            lost_session: it.lost.as_ref().map(|lost| LostSession {
                folder: lost.folder.as_deref().map(files::uri),
            }),
        }),
    }
}

fn state(it: &Automation, run: &Run) -> AutomationRunState {
    let AutomationRunSummary {
        resource,
        automation,
        origin,
        lifecycle,
        primary_session,
        meta,
        ..
    } = summary(it, run);
    AutomationRunState {
        resource,
        automation,
        origin,
        lifecycle,
        sessions: primary_session.iter().cloned().collect(),
        primary_session,
        meta,
    }
}

fn summary(it: &Automation, run: &Run) -> AutomationRunSummary {
    let has_session = run.has_session();
    let session = has_session.then(|| names::session_uri(&run.session));
    let origin = match &run.cause {
        Cause::Time {
            trigger,
            at,
            is_late,
        } => AutomationRunOrigin::Trigger(AutomationTriggeredRunOrigin {
            trigger_id: trigger.clone(),
            scheduled_for: Some(time(*at)),
            catch_up: is_late.then_some(true),
            event: None,
        }),
        Cause::Hand(_) => AutomationRunOrigin::Manual(AutomationManualRunOrigin {}),
    };
    let ended = run.ended.as_ref();
    AutomationRunSummary {
        resource: names::run_uri(run.id),
        automation: names::automation_uri(&it.id),
        origin,
        lifecycle: lifecycle(run),
        session_count: i64::from(session.is_some()),
        primary_session: session,
        meta: to_meta(&RunExtra {
            turn: run.prompt.to_string(),
            cost: cost(run.cost, run.is_estimate),
            said: ended.map(|it| it.said.clone()).unwrap_or_default(),
            is_quiet: ended.is_some_and(|it| it.is_quiet),
            waits: run.waits,
        }),
    }
}

fn lifecycle(run: &Run) -> AutomationRunLifecycle {
    let created_at = time(run.created);
    let started_at = run.started.map(time);
    let Some(Ended { at, how, .. }) = &run.ended else {
        return match started_at {
            Some(started_at) => AutomationRunLifecycle::Running(AutomationRunningRunLifecycle {
                created_at,
                started_at,
            }),
            None => AutomationRunLifecycle::Pending(AutomationPendingRunLifecycle { created_at }),
        };
    };
    let completed_at = time(*at);
    match how {
        End::Completed => AutomationRunLifecycle::Completed(AutomationCompletedRunLifecycle {
            started_at: started_at.unwrap_or_else(|| created_at.clone()),
            created_at,
            completed_at,
            usage: None,
        }),
        End::Cancelled => AutomationRunLifecycle::Cancelled(AutomationCancelledRunLifecycle {
            created_at,
            started_at,
            completed_at,
        }),
        End::Failed { why, message } => {
            let error_type = match why {
                Why::Outage => "outage",
                Why::Limit => "limit",
                Why::Other => "other",
            };
            AutomationRunLifecycle::Failed(AutomationFailedRunLifecycle {
                created_at,
                started_at,
                completed_at,
                error: ErrorInfo {
                    error_type: error_type.into(),
                    message: message.clone(),
                    stack: None,
                    meta: None,
                    extra: Map::new(),
                },
            })
        }
    }
}

fn cost(nanos: u64, is_estimate: bool) -> Option<extension::Cost> {
    let cost = Cost {
        nanos,
        unit: CostUnit::CopilotAiCredit,
        is_estimate,
    };
    (nanos > 0).then(|| show::cost(cost))
}

fn time(at: Timestamp) -> String {
    format!("{at:.3}")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio_util::sync::CancellationToken;

    use super::*;

    /// The check of an agent's commands does that. Otherwise, it would say to the user that there's no
    /// automation with this name.
    #[test]
    fn whoever_needs_all_of_them_waits_until_they_have_been_read() {
        let (shown, is_read) = (Catalogue::default(), AtomicBool::new(false));
        let hub = Hub::new(0, CancellationToken::new());
        thread::scope(|scope| {
            scope.spawn(|| {
                shown.all();
                assert!(is_read.load(Ordering::Relaxed), "nobody knows them yet");
            });
            thread::sleep(Duration::from_millis(100));
            is_read.store(true, Ordering::Relaxed);
            shown.update(&hub, &[], Timestamp::UNIX_EPOCH);
        });
    }
}
