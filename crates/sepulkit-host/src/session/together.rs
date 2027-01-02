//! What everybody has used for what the user has said in a session.
//!
//! An agent can let others work for it, and then most of the costs are in their sessions. So each prompt
//! of an agent says [where the user has asked for that](sepulkit_link::extension::Chain::asked_in), and
//! whoever gets it tells that session what it uses. That one adds it up, from the last word of the user on.
//! Several can want something from the same session, so each turn counts for whoever has asked for it.
//!
//! This is only for the user to see. If the host dies between the two, a reply is missing there.

use std::{collections::BTreeSet, mem, ops::Not};

use sepulkit_core::{
    agent::Event,
    id::{PromptId, SessionId},
    message::{Author, Cost},
};
use sepulkit_link::extension::Together;
use serde::{Deserialize, Serialize};

use super::{Job, open::Open};
use crate::{prompts, show};

pub const NOTHING: Cost = Cost::credits(0);

/// What a session hears of others that work for it.
pub enum OfOthers {
    /// This one has used so much more.
    Used(SessionId, Cost),
    /// There's one on another device. What that uses isn't known here.
    Elsewhere,
}

/// Since the last word of the user. Saved with the session, so this may only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Used {
    /// What this session itself has cost until then, or for others, in billionths of a credit.
    #[serde(skip_serializing_if = "is_zero")]
    before: u64,
    #[serde(skip_serializing_if = "is_zero")]
    by_others: u64,
    /// So much of these two was paid in dollars.
    #[serde(skip_serializing_if = "is_zero")]
    dollars_before: u64,
    #[serde(skip_serializing_if = "is_zero")]
    dollars_by_others: u64,
    #[serde(skip_serializing_if = "Not::not")]
    is_estimate: bool,
    /// Those that have used something.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    others: BTreeSet<SessionId>,
    #[serde(skip_serializing_if = "Not::not")]
    is_more: bool,
}

fn is_zero(nanos: &u64) -> bool {
    *nanos == 0
}

impl Used {
    /// This doesn't count, because it was there before, or it was for others.
    fn leave_out(&mut self, cost: Cost) {
        self.before += cost.nanos;
        self.dollars_before += cost.in_dollars;
    }

    fn add(&mut self, news: OfOthers) {
        match news {
            OfOthers::Used(who, cost) => {
                self.by_others += cost.nanos;
                self.dollars_by_others += cost.in_dollars;
                self.is_estimate |= cost.is_estimate;
                self.others.insert(who);
            }
            OfOthers::Elsewhere => self.is_more = true,
        }
    }

    /// `own` is what the session has cost by now. `None` if there's nothing to say that isn't there already.
    fn show(&self, own: Cost) -> Option<Together> {
        let before = Cost {
            in_dollars: self.dollars_before,
            ..Cost::credits(self.before)
        };
        let by_others = Cost {
            in_dollars: self.dollars_by_others,
            is_estimate: self.is_estimate,
            ..Cost::credits(self.by_others)
        };
        let all = own.saturating_sub(before) + by_others;
        if all.nanos == 0 || self.others.is_empty() && !self.is_more {
            return None;
        }
        Some(Together {
            cost: show::cost(all),
            others: self.others.len(),
            is_more: self.is_more,
        })
    }
}

impl Open {
    /// The user has said something here, so it begins anew. That's saved together with the turn that follows.
    pub fn begin_to_count(&mut self) {
        let before = self.marks.used.take();
        // What the agent waits for on another device goes on.
        let is_more = before.is_some_and(|it| it.is_more) && !self.agent.agent().is_done();
        self.marks.used = self.cost_so_far().map(|cost| {
            let mut used = Used {
                is_more,
                ..Used::default()
            };
            used.leave_out(cost);
            used
        });
    }

    pub fn hear_of_others(&mut self, news: OfOthers) {
        if let Some(used) = &mut self.marks.used {
            used.add(news);
            self.marks_have_changed();
        }
    }

    pub fn together(&self) -> Option<Together> {
        self.marks.used.as_ref()?.show(self.cost_so_far()?)
    }

    /// A turn is about to start or to go on. `is_steered` if the last one has only ended to make way for it.
    pub fn note_who_has_asked(&mut self, event: &Event, is_steered: bool) {
        let known = |turn: &PromptId| self.marks.asked_before.get(turn).copied();
        let (turn, asked_in) = match event {
            Event::TurnResumed { turn } => (*turn, known(turn)),
            // Whoever steers an agent only adds something to what it's doing.
            Event::TurnStarted { turn, .. } if is_steered => (*turn, self.marks.asked_in),
            Event::TurnStarted {
                turn,
                goes_on_from: Some(before),
                ..
            } => (*turn, known(before)),
            // A run of an automation goes on.
            Event::TurnStarted { turn, message, .. } if message.author == Author::Sepulkit => {
                (*turn, self.marks.asked_in)
            }
            Event::TurnStarted { turn, extra, .. } => {
                let asked_in = prompts::asked_in(extra);
                (*turn, asked_in.filter(|it| *it != self.id))
            }
            _ => return,
        };
        if asked_in != self.marks.asked_in {
            // What was there before belongs to whoever had asked for that.
            self.look_at_cost_now();
            self.marks.asked_in = asked_in;
            self.marks_have_changed();
        }
        if asked_in.is_some() || !self.marks.asked_before.is_empty() {
            let mut before = mem::take(&mut self.marks.asked_before);
            before.retain(|turn, _| self.may_go_on(*turn));
            before.extend(asked_in.map(|it| (turn, it)));
            self.marks.asked_before = before;
            self.marks_have_changed();
        }
    }

    /// Whether this turn can be resumed, or has left something in the background.
    fn may_go_on(&self, turn: PromptId) -> bool {
        let agent = self.agent.agent();
        let ended = agent.waiting().iter().filter_map(|it| it.ended.as_ref());
        let mut left = agent.background().iter().chain(ended.map(|it| &it.what));
        left.any(|it| it.turn == Some(turn)) || agent.failed().is_some_and(|it| it.0 == turn)
    }

    /// Tells it where the user has asked for this. `before` is what the session had cost the last time.
    pub fn pass_cost_on(&mut self, before: Cost) {
        let Some((now, asked_in)) = self.cost_so_far().zip(self.marks.asked_in) else {
            return;
        };
        let more = now.saturating_sub(before);
        if more.nanos == 0 {
            return;
        }
        if let Some(used) = &mut self.marks.used {
            // It isn't for anything that the user has said here.
            used.leave_out(more);
            self.marks_have_changed();
        }
        self.tell_about_others(asked_in, OfOthers::Used(self.id, more));
    }

    /// An agent of this session has given work to another device.
    pub fn note_elsewhere(&mut self, asked_in: Option<SessionId>) {
        match asked_in {
            Some(it) if it != self.id => self.tell_about_others(it, OfOthers::Elsewhere),
            _ => self.hear_of_others(OfOthers::Elsewhere),
        }
    }

    fn tell_about_others(&self, asked_in: SessionId, news: OfOthers) {
        let (host, job) = (&self.host, Job::HearOfOthers(news));
        if host.stop.is_cancelled() {
            // Nobody opens anything any more.
            host.sessions.tell(asked_in, job);
        } else {
            host.sessions.send(host, asked_in, job);
        }
    }
}
