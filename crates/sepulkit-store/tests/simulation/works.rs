//! Whose work everything is, and who may go on with what. This says the rules once more, only from what was
//! saved: the agent takes notes of all of this, and here it follows from what has happened.

use std::collections::{BTreeSet, HashMap, HashSet};

use sepulkit_core::{
    agent::{Delivery, Prompt, Record, TurnEnd},
    id::{ExecutionId, PromptId},
};

/// `None` stands for the user's own.
pub type Work = Option<PromptId>;

/// Why nothing of somebody else's work starts by itself.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    Failed,
    Stopped,
}

#[derive(Default)]
pub struct Works {
    /// What hasn't started yet, in its order.
    waiting: Vec<Prompt>,
    /// These have been here, whatever has become of them.
    known: HashSet<PromptId>,
    /// All others that something here was for.
    others: BTreeSet<PromptId>,
    /// In whose turn something was left in the background, also after its end.
    left_in: HashMap<ExecutionId, Work>,
    /// The user has stopped this turn, or their own has failed. When another agent wanted something new after that,
    /// these prompts were still waiting.
    set_aside: HashMap<PromptId, PromptId>,

    /// Of the last turn, also after its end.
    turn: Work,
    id: Option<PromptId>,
    is_running: bool,
    /// The user has stopped it.
    is_stopping: bool,
    /// It was only stopped because a device is lost.
    goes_on: bool,
    /// Prompts that had been waiting for longer when it began.
    older: HashSet<PromptId>,
    /// Since the user has stopped it, other agents have asked for these.
    since_stop: HashSet<PromptId>,
    /// And the user has said these, in this order.
    answers: Vec<PromptId>,
    /// What others had written for a turn that the user was just stopping, and then they've sent it themselves.
    claimed: HashSet<PromptId>,
    /// Somebody has steered the last turn, and this was its work.
    steered: Option<Work>,

    /// The user's own doesn't go on by itself, since the end of this turn.
    paused_by: Option<PromptId>,
    broken_off: HashMap<PromptId, Why>,
    /// The user has gone on in their place, so everything of them is theirs, whenever it comes.
    taken_over: HashSet<PromptId>,
    /// The last turn here came to an end before it was done, and the user hasn't said anything since then.
    has_just_ended: Work,
    /// Somebody has written this after a stop or a failure, so it comes before all others.
    first: Option<PromptId>,
}

impl Works {
    /// Of the last turn.
    pub fn of_turn(&self) -> Work {
        self.owner(self.turn)
    }

    pub fn of_task(&self, call: ExecutionId) -> Work {
        self.owner(self.left_in[&call])
    }

    /// All that aren't the user's own, or weren't when they came.
    pub fn others(&self) -> impl Iterator<Item = PromptId> {
        self.others.iter().copied()
    }

    pub fn of_prompt(&self, prompt: &Prompt) -> Work {
        let task = prompt.ended.as_ref().map(|it| it.what.call);
        match task.or(prompt.silent) {
            _ if self.claimed.contains(&prompt.id) => None,
            Some(call) => self.of_task(call),
            None => self.owner(self.set_aside.get(&prompt.id).copied().or(prompt.work)),
        }
    }

    fn owner(&self, work: Work) -> Work {
        work.filter(|work| !self.taken_over.contains(work))
    }

    /// Whether nothing of it starts by itself.
    pub fn is_broken_off(&self, work: Work) -> bool {
        match work {
            None => self.paused_by.is_some(),
            Some(work) => self.broken_off.contains_key(&work),
        }
    }

    /// Something that isn't the user's own, and that nobody has gone on with.
    pub fn newest_broken_off(&self) -> Option<PromptId> {
        self.broken_off.keys().copied().max()
    }

    pub fn has_broken_off_others(&self, work: Work) -> bool {
        let is_other = |other: &PromptId| Some(*other) != work;
        self.paused_by.is_some() && work.is_some() || self.broken_off.keys().any(is_other)
    }

    /// Whether the running turn has to make way for something.
    pub fn is_steered(&self) -> bool {
        self.waiting.iter().any(|prompt| self.steers(prompt))
    }

    fn steers(&self, prompt: &Prompt) -> bool {
        let work = self.of_prompt(prompt);
        prompt.delivery == Delivery::Steer
            && !self.older.contains(&prompt.id)
            // Another agent can only do that if it's about the same work.
            && (!prompt.from_agent || work == self.of_turn())
            && !self.is_broken_off(work)
    }

    fn is_from_user(&self, prompt: PromptId) -> bool {
        let mut waiting = self.waiting.iter();
        let prompt = waiting.find(|it| it.id == prompt);
        prompt.is_some_and(|it| !it.from_agent && self.of_prompt(it).is_none())
    }

    /// How the user has said that it goes on since they've stopped the turn, if they have.
    fn answer(&self) -> Option<PromptId> {
        let notes = self.waiting.iter().filter(|it| it.delivery.is_note());
        let notes: HashSet<PromptId> = notes.map(|it| it.id).collect();
        let mut answers = self.answers.iter().filter(|it| !notes.contains(it));
        answers.find(|it| self.is_from_user(**it)).copied()
    }

    fn comes_no_more(&mut self, prompt: PromptId) {
        if self.first == Some(prompt) {
            self.first = self.answer().filter(|_| self.is_running);
        }
    }

    pub fn saved(&mut self, record: &Record) {
        match record {
            Record::PromptAccepted(prompt) => self.accepted(prompt),
            Record::PromptRemoved { id } => self.waits_no_more(*id),
            Record::Noted {
                prompt: Some(note), ..
            } => {
                let note = self.waiting.iter().find(|it| it.id == *note).unwrap();
                let is_own = self.of_prompt(note) == self.of_turn();
                assert!(is_own || note.delivery == Delivery::Note, "somebody else's");
                self.waits_no_more(note.id);
            }
            Record::PromptsOrdered { order } => {
                let place = |prompt: &Prompt| order.iter().position(|id| *id == prompt.id);
                self.waiting
                    .sort_by_key(|prompt| place(prompt).unwrap_or(usize::MAX));
            }

            Record::TurnStarted { turn, work, .. } => self.started(*turn, *work),
            Record::TurnResumed { turn, .. } => {
                // What it has left may have been set aside.
                if self.broken_off.get(turn) == Some(&Why::Stopped) {
                    self.taken_over(*turn);
                }
                self.goes_on_with(self.of_turn());
                self.has_just_ended = None;
                self.since_stop.clear();
                self.answers.clear();
                (self.is_running, self.is_stopping) = (true, false);
            }
            Record::StopWanted { goes_on, .. } => {
                (self.is_stopping, self.goes_on) = (!goes_on, *goes_on);
            }
            Record::TurnEnded { end, .. } => self.ended(end),
            Record::CallEnded(ended) if ended.background.is_some() => {
                self.left_in.insert(ended.call, self.turn);
            }
            _ => {}
        }
    }

    fn waits_no_more(&mut self, prompt: PromptId) {
        self.waiting.retain(|it| it.id != prompt);
        self.comes_no_more(prompt);
    }

    fn goes_on_with(&mut self, work: Work) {
        match work {
            None => self.paused_by = None,
            Some(work) => _ = self.broken_off.remove(&work),
        }
    }

    /// What other agents want now starts. But whatever else was left of this work stays as the user has stopped it.
    fn lets_in(&mut self, new: &HashSet<PromptId>, work: Work, turn: PromptId) {
        self.goes_on_with(work);
        let is_left = |it: &&Prompt| self.of_prompt(it) == work && !new.contains(&it.id);
        let waiting = self.waiting.iter().filter(is_left);
        let waiting: Vec<PromptId> = waiting.map(|it| it.id).collect();
        let tasks = self.left_in.keys().copied();
        let tasks: Vec<ExecutionId> = tasks.filter(|it| self.of_task(*it) == work).collect();
        for call in tasks {
            self.left_in.insert(call, Some(turn));
        }
        waiting.iter().for_each(|it| _ = self.claimed.remove(it));
        self.set_aside
            .extend(waiting.into_iter().map(|it| (it, turn)));
        self.others.insert(turn);
        self.broken_off.insert(turn, Why::Stopped);
    }

    fn accepted(&mut self, prompt: &Prompt) {
        self.known.insert(prompt.id);
        self.others.extend(prompt.work);
        self.older.remove(&prompt.id);
        self.set_aside.remove(&prompt.id);
        let place = self.waiting.iter().position(|it| it.id == prompt.id);
        match place {
            Some(place) => self.waiting[place] = prompt.clone(),
            None => self.waiting.push(prompt.clone()),
        }
        let is_note = prompt.delivery.is_note();
        let is_stopping = self.is_running && self.is_stopping;
        if is_stopping && !prompt.from_agent && !is_note && self.of_prompt(prompt) == self.of_turn()
        {
            self.claimed.insert(prompt.id);
        }
        let work = self.of_prompt(prompt);
        let why = work.and_then(|work| self.broken_off.get(&work).copied());
        // If this is where a run has begun, only the user can go on with it after a stop.
        if prompt.from_agent && !self.is_from_here(work) {
            if is_stopping && work == self.of_turn() {
                self.since_stop.insert(prompt.id);
            } else if let Some(turn) = self.paused_by.filter(|_| work.is_none()) {
                self.lets_in(&HashSet::from([prompt.id]), None, turn);
            }
        }
        if is_note {
            self.comes_no_more(prompt.id);
            let is_about_task = prompt.ended.is_some() || prompt.silent.is_some();
            if prompt.delivery == Delivery::Wake && !is_about_task && work.is_some() {
                self.goes_on_with(work);
            }
            return;
        }
        let is_stopped = why == Some(Why::Stopped);
        if prompt.from_agent && is_stopped {
            // Only the user can bring that back.
            return;
        }
        let is_from_user = !prompt.from_agent && (work.is_none() || is_stopped);
        if is_stopping && is_from_user && !self.answers.contains(&prompt.id) {
            self.answers.push(prompt.id);
        }
        let mut comes_first = self.is_broken_off(work) || is_from_user && is_stopping;
        self.goes_on_with(work);
        if is_from_user {
            self.goes_on_with(None);
            let stopped = self.broken_off.iter();
            let stopped = stopped.filter(|(_, why)| **why == Why::Stopped);
            let theirs = stopped.map(|(work, _)| *work).chain(self.has_just_ended);
            let theirs: Vec<PromptId> = theirs.chain(work).collect();
            self.has_just_ended = None;
            comes_first |= !theirs.is_empty();
            theirs.into_iter().for_each(|work| self.taken_over(work));
        }
        let first = self
            .waiting
            .iter()
            .find(|it| Some(it.id) == self.first && self.is_from_user(it.id));
        // What they had written before the stop is no word about it.
        let is_users = first.is_some_and(|first| {
            let is_about_it = is_stopping && self.of_prompt(first) == self.of_turn();
            !is_about_it || self.answers.contains(&first.id)
        });
        let was_waiting = place.is_some();
        if comes_first && (!is_users || is_from_user && was_waiting) {
            self.first = Some(prompt.id);
        }
    }

    fn taken_over(&mut self, work: PromptId) {
        self.broken_off.remove(&work);
        self.taken_over.insert(work);
    }

    fn is_from_here(&self, work: Work) -> bool {
        work.is_some_and(|work| self.known.contains(&work))
    }

    fn started(&mut self, turn: PromptId, work: Work) {
        let prompt = self.waiting.iter().find(|it| it.id == turn).unwrap();
        // Whoever does the same work doesn't take over.
        let steered = self.steered.take();
        let is_first = self.first.is_none_or(|first| first == turn);
        assert!(is_first || steered.is_some(), "somebody else comes first");
        assert_eq!(work, self.of_prompt(prompt), "it's about something else");
        assert!(!self.is_broken_off(work), "nobody has wanted that to go on");
        let before = self.waiting.iter().map(|it| it.id);
        self.older = before.take_while(|id| *id != turn).collect();
        if let Some(steered) = steered.flatten().filter(|it| Some(*it) != work) {
            self.taken_over(steered);
        }
        self.waits_no_more(turn);
        self.has_just_ended = None;
        self.since_stop.clear();
        self.answers.clear();
        (self.turn, self.id) = (work, Some(turn));
        (self.is_running, self.is_stopping, self.goes_on) = (true, false, false);
    }

    fn ended(&mut self, end: &TurnEnd) {
        let is_steered = self.is_steered();
        self.is_running = false;
        let (work, id) = (self.of_turn(), self.id.unwrap());
        let is_answered = self.answer().is_some();
        match (end, work) {
            (TurnEnd::Completed, _) => {}
            (TurnEnd::Steered, work) => {
                assert!(is_steered, "nobody had to come right away");
                self.steered = Some(work);
            }

            (TurnEnd::Refused | TurnEnd::Failed(_), _) => {
                let is_outage = matches!(end, TurnEnd::Failed(it) if it.kind.is_outage());
                match work {
                    None => self.paused_by = Some(id),
                    Some(work) => _ = self.broken_off.insert(work, Why::Failed),
                }
                self.has_just_ended = work.filter(|_| !is_outage);
            }

            // The user has already said what comes next.
            (_, Some(work)) if is_answered => self.taken_over(work),
            (_, None) if is_answered || self.goes_on => {}
            (_, Some(work)) if self.is_from_here(Some(work)) => {
                self.broken_off.insert(work, Why::Stopped);
            }
            // Only somebody in another session knows how it goes on.
            (_, Some(_)) => {
                if self.is_stopping {
                    let new = std::mem::take(&mut self.since_stop);
                    self.lets_in(&new, work, id);
                }
                self.has_just_ended = work;
            }
            (_, None) => {
                self.paused_by = Some(id);
                let new = std::mem::take(&mut self.since_stop);
                if !new.is_empty() {
                    self.lets_in(&new, None, id);
                }
            }
        }
        // It was written before that, so it's no word about it.
        let mut waiting = self.waiting.iter();
        let first = waiting.find(|it| Some(it.id) == self.first);
        if first.is_some_and(|it| self.is_broken_off(self.of_prompt(it))) {
            self.first = None;
        }
    }
}
