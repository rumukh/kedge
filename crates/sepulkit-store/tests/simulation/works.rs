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
    /// The user has stopped this turn of their own. When another agent wanted something after that, these prompts
    /// were still waiting.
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
    /// Somebody has steered the last turn, and this was its work.
    steered: Work,

    /// The user's own doesn't go on by itself.
    is_paused: bool,
    /// Because they've stopped this turn.
    stopped: Option<PromptId>,
    broken_off: HashMap<PromptId, Why>,
    /// The user has gone on in their place, so everything of them is theirs, whenever it comes.
    taken_over: HashSet<PromptId>,
    /// The last turn here has failed, and the user hasn't said anything since then.
    has_just_failed: Work,
    /// Whoever has said how it goes on here.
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
            None => self.is_paused,
            Some(work) => self.broken_off.contains_key(&work),
        }
    }

    /// Something that isn't the user's own, and that nobody has gone on with.
    pub fn newest_broken_off(&self) -> Option<PromptId> {
        self.broken_off.keys().copied().max()
    }

    pub fn has_broken_off_others(&self, work: Work) -> bool {
        let is_other = |other: &PromptId| Some(*other) != work;
        self.is_paused && work.is_some() || self.broken_off.keys().any(is_other)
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

    fn has_answer(&self) -> bool {
        self.first.is_some_and(|first| self.is_from_user(first))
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
            Record::TurnResumed { .. } => {
                self.goes_on_with(self.of_turn());
                self.has_just_failed = None;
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
        self.first.take_if(|first| *first == prompt);
    }

    fn goes_on_with(&mut self, work: Work) {
        match work {
            None => (self.is_paused, self.stopped) = (false, None),
            Some(work) => _ = self.broken_off.remove(&work),
        }
    }

    /// What another agent wants starts. But whatever else is the user's stays as they've stopped it.
    fn lets_in(&mut self, new: PromptId) {
        let Some(turn) = self.stopped else { return };
        self.goes_on_with(None);
        let is_users = |works: &Self, it: &Prompt| works.of_prompt(it).is_none() && it.id != new;
        let waiting = self.waiting.iter().filter(|it| is_users(self, it));
        let waiting: Vec<PromptId> = waiting.map(|it| it.id).collect();
        let tasks = self.left_in.keys().copied();
        let tasks: Vec<ExecutionId> = tasks.filter(|it| self.of_task(*it).is_none()).collect();
        for call in tasks {
            self.left_in.insert(call, Some(turn));
        }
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
        let work = self.of_prompt(prompt);
        let why = work.and_then(|work| self.broken_off.get(&work).copied());
        if prompt.from_agent && work.is_none() {
            self.lets_in(prompt.id);
        }
        if prompt.delivery.is_note() {
            self.first.take_if(|first| *first == prompt.id);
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
        let mut comes_first =
            self.is_broken_off(work) || work.is_none() && self.is_stopping && self.is_running;
        self.goes_on_with(work);
        if is_from_user {
            self.is_paused = false;
            let stopped = self.broken_off.iter();
            let stopped = stopped.filter(|(_, why)| **why == Why::Stopped);
            let theirs = stopped.map(|(work, _)| *work).chain(self.has_just_failed);
            let theirs: Vec<PromptId> = theirs.chain(work).collect();
            self.has_just_failed = None;
            comes_first |= !theirs.is_empty();
            theirs.into_iter().for_each(|work| self.taken_over(work));
        }
        if comes_first && (is_from_user || !self.has_answer()) {
            self.first = Some(prompt.id);
        }
    }

    fn taken_over(&mut self, work: PromptId) {
        self.broken_off.remove(&work);
        self.taken_over.insert(work);
    }

    fn started(&mut self, turn: PromptId, work: Work) {
        let prompt = self.waiting.iter().find(|it| it.id == turn).unwrap();
        // Whoever does the same work doesn't take over.
        let steered = self.steered.take();
        let has_steered = prompt.delivery == Delivery::Steer;
        let is_first = self.first.is_none_or(|first| first == turn);
        assert!(is_first || has_steered, "somebody else comes first");
        assert_eq!(work, self.of_prompt(prompt), "it's about something else");
        let before = self.waiting.iter().map(|it| it.id);
        self.older = before.take_while(|id| *id != turn).collect();
        if let Some(steered) = steered.filter(|it| Some(*it) != work) {
            self.taken_over(steered);
        }
        self.waits_no_more(turn);
        self.goes_on_with(work);
        self.has_just_failed = None;
        (self.turn, self.id) = (work, Some(turn));
        (self.is_running, self.is_stopping, self.goes_on) = (true, false, false);
    }

    fn ended(&mut self, end: &TurnEnd) {
        self.is_running = false;
        let work = self.of_turn();
        let has_answer = self.has_answer();
        match (end, work) {
            (TurnEnd::Completed, _) => {}
            (TurnEnd::Steered, work) => self.steered = work,

            (TurnEnd::Refused | TurnEnd::Failed(_), None) => self.is_paused = true,
            (TurnEnd::Refused, Some(work)) => self.has_failed(work, true),
            (TurnEnd::Failed(failure), Some(work)) => {
                self.has_failed(work, !failure.kind.is_outage());
            }

            (TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished, None) => {
                if !self.goes_on && !has_answer {
                    (self.is_paused, self.stopped) = (true, self.id);
                    let first = self.waiting.iter().find(|it| Some(it.id) == self.first);
                    let first = first.filter(|it| self.of_prompt(it).is_none());
                    let first = first.map(|it| it.id);
                    first.into_iter().for_each(|first| self.lets_in(first));
                }
            }
            // The user has already said what comes next.
            (TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished, Some(work))
                if has_answer =>
            {
                self.taken_over(work);
            }
            (TurnEnd::Stopped | TurnEnd::TakenBack | TurnEnd::Unfinished, Some(work)) => {
                match self.known.contains(&work) {
                    true => _ = self.broken_off.insert(work, Why::Stopped),
                    // Only somebody in another session knows how it goes on.
                    false => self.has_failed(work, true),
                }
            }
        }
    }

    fn has_failed(&mut self, work: PromptId, is_over: bool) {
        self.broken_off.insert(work, Why::Failed);
        self.has_just_failed = is_over.then_some(work);
    }
}
