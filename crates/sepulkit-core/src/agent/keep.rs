//! Keeps a conversation in the server's cache while nobody asks anything.
//!
//! After an hour, Claude's server has forgotten a conversation, and the next request pays the full
//! price for all of it. If the last request comes once more before that, the server keeps it for
//! another hour. That costs a fortieth as much, so it pays off even if the user often doesn't come
//! back in time.
//!
//! The user hardly ever comes back to what another agent or an automation has started. So there, the server
//! only has to keep it for [five minutes](super::Stretch::short_cache), and writing costs less. But a
//! command, or a single reply, can take longer than that. So as long as the agent is at work, the last request
//! comes once more shortly before, also if the model is still replying to it, or if the agent waits for a task in
//! the background and goes on by itself after that. Once it's done, nobody keeps it any more. In the real
//! conversations of a few months, that was a tenth cheaper than an hour.
//!
//! It's the same request to the last byte, except that it asks for only one token. So it finds
//! everything in the cache and writes nothing. If the user has chosen another effort since then, it
//! still has the old one, and the next real request begins with it, too.
//!
//! Whether it's time for that follows from the records and from the clock. An agent that was
//! restored, or a computer that has slept, comes to the same conclusion: if it's too late, it isn't
//! sent, because then it would pay for everything itself. And it's saved before it's sent, so that after a
//! crash or a change of hosts, it isn't sent a second time.

use std::time::Duration;

use super::{
    Setup, Trust,
    context::{self, Plan},
    state::{Answered, State, sent_at},
};
use crate::{blob::SizeOf, id::RequestId, time::Timestamp};

/// How a server keeps a conversation.
struct Way {
    lasts: Duration,
    /// So long before the end, it's time.
    early: Duration,
    /// With less than this left, it may arrive too late.
    reserve: Duration,
    /// So many in a row at most.
    most: u32,
}

const MINUTE: Duration = Duration::from_secs(60);

/// How long before the end of an hour it's time.
pub(super) const EARLY: Duration = Duration::from_secs(3 * 60);

impl Way {
    fn of(state: &State) -> Option<Self> {
        let model = &state.carried.model;
        let times = |minutes: Option<u32>| Some(MINUTE * minutes?);
        Some(match state.stretch.as_ref()?.short_cache {
            true => Self {
                lasts: times(model.short_cache_minutes)?,
                early: MINUTE / 2,
                reserve: MINUTE / 6,
                // After that, it costs more than it saves.
                most: 3,
            },
            false => Self {
                lasts: times(model.cache_minutes.filter(|_| model.cache_renews))?,
                early: EARLY,
                reserve: MINUTE,
                // By then, the user probably doesn't come back that soon.
                most: 4,
            },
        })
    }
}

pub(super) struct Due {
    /// When to send it once more. That may be now.
    pub at: Timestamp,
    /// When the server forgets it.
    pub end: Timestamp,
    pub last: Answered,
}

/// `running` is the request that a model is replying to. `None` if it doesn't pay off, or if it's too late. For
/// the rest, see [`context::plan`].
pub(super) fn due(
    state: &State,
    setup: &Setup,
    trust: &Trust,
    size_of: &SizeOf,
    running: Option<RequestId>,
    now: Timestamp,
) -> Option<Due> {
    let way = Way::of(state)?;
    let carried = &state.carried;
    let (last, asked) = match running {
        Some(request) => {
            let last = Answered {
                messages: state.history.len(),
                asked: state.whom.len(),
                request,
            };
            (last, carried.asked.max(Some(sent_at(request, now)))?)
        }
        None => (state.answered.clone()?, carried.asked?),
    };
    let before = |time| asked + way.lasts.saturating_sub(time);
    let (at, end) = (before(way.early), asked + way.lasts);
    let keeping = &carried.keeping;
    let is_it = keeping.again.is_none_or(|again| again == last.request);
    let is_over = keeping.is_over || is_it && (keeping.open.is_some() || keeping.times >= way.most);
    let is_too_late = now > before(way.reserve);
    // Once a request runs again, an earlier failure is over.
    let has_trouble = running.is_none() && carried.trouble.failures > 0;
    let model = &state.whom[..last.asked].last()?.model;
    if *model != carried.model.model || is_too_late || has_trouble || is_over {
        return None;
    }
    let due = Due { at, end, last };
    // This comes with each word of a reply, so it mustn't take long.
    if running.is_some() && at > now {
        return Some(due);
    }
    let is_short = state.stretch.as_ref()?.short_cache;
    let is_long = is_short || context::size(state) >= setup.limits.kept_from;
    // Otherwise, the next request has another beginning.
    let plans = || context::plan(state, setup, trust, size_of, None, now);
    (is_long && matches!(plans(), Plan::Ask)).then_some(due)
}
