//! Keeps a conversation in the server's cache while nobody asks anything.
//!
//! After an hour, Claude's server has forgotten a conversation, and the next request pays the full
//! price for all of it. If the last request comes once more before that, the server keeps it for
//! another hour. That costs a fortieth as much, so it pays off even if the user often doesn't come
//! back in time.
//!
//! It's the same request to the last byte, except that it asks for only one token. So it finds
//! everything in the cache and writes nothing. If the user has chosen another effort since then, it
//! still has the old one, and the next real request begins with it, too.
//!
//! Whether it's time for that follows from the records and from the clock. An agent that was
//! restored, or a computer that has slept, comes to the same conclusion: if it's too late, it isn't
//! sent, because then it would pay for everything itself.

use std::time::Duration;

use super::{
    Setup, Trust,
    context::{self, Plan},
    state::State,
};
use crate::{blob::SizeOf, time::Timestamp};

/// After so many in a row, the user probably doesn't come back that soon.
const MOST: u32 = 4;
/// How many minutes before the end it's time.
const EARLY: u32 = 3;
/// With less than this left, in minutes, it may arrive too late.
const RESERVE: u32 = 1;

pub(super) struct Due {
    /// When to send the last request once more. That may be now.
    pub at: Timestamp,
    /// When the server forgets it.
    pub end: Timestamp,
}

/// `None` if it doesn't pay off, or if it's too late. For the rest, see [`context::plan`].
pub(super) fn due(
    state: &State,
    setup: &Setup,
    trust: &Trust,
    size_of: &SizeOf,
    now: Timestamp,
) -> Option<Due> {
    let carried = &state.carried;
    let (model, keeping) = (&carried.model, &carried.keeping);
    let minutes = model.cache_minutes.filter(|_| model.cache_renews)?;
    let (asked, answered) = (carried.asked?, state.answered.as_ref()?);
    let after = |minutes: u32| asked + Duration::from_secs(60 * u64::from(minutes));
    let last = state.whom[..answered.asked].last()?;
    let is_too_late = now > after(minutes.saturating_sub(RESERVE));
    let has_trouble = carried.trouble.failures > 0;
    let is_over = keeping.is_over || keeping.times >= MOST;
    if last.model != model.model || is_too_late || has_trouble || is_over {
        return None;
    }
    let is_long = context::size(state) >= setup.limits.kept_from;
    // Otherwise, the next request has another beginning.
    let plans = || context::plan(state, setup, trust, size_of, now);
    let is_useful = is_long && matches!(plans(), Plan::Ask);
    is_useful.then(|| Due {
        at: after(minutes.saturating_sub(EARLY)),
        end: after(minutes),
    })
}
