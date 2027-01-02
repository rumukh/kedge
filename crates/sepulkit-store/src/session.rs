//! An agent whose every step is saved.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use sepulkit_core::{
    agent::{
        Action, Agent, Changed, Entry, Event, Input, Kept, Output, Record, Refusal, Setup, Step,
        Taken, Turn, TurnEnd,
    },
    id::{GrantId, PromptId},
    time::Timestamp,
};
use serde_json::Value;

use crate::{
    Care, SessionInfo, Spent, Store, StoreError,
    file::{SessionFile, read_cost, read_times_kept, read_turn},
    store::Ticket,
};

/// How old the time in the list of sessions may get while a session works.
const LIST_REFRESH: Duration = Duration::from_secs(5);

/// An agent whose every step is saved.
pub struct Session {
    agent: Agent,
    file: SessionFile,
    info: SessionInfo,
    /// Whether the index knows that there may be something to do, and a power cut doesn't change that.
    marked: bool,
    /// The time of the last change that the index knows.
    listed: Timestamp,
    /// What couldn't be saved yet.
    held_back: HeldBack,
    store: Store,
    /// Goes last, after the file is closed.
    _ticket: Ticket,
}

#[derive(Default)]
struct HeldBack {
    records: Vec<Entry>,
    events: Vec<Event>,
    actions: Vec<Action>,
    /// The session has another folder now.
    has_moved: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.store.0.hurry.leave_log(self.file.db());
    }
}

impl Session {
    pub(crate) fn new(
        store: Store,
        ticket: Ticket,
        file: SessionFile,
        mut agent: Agent,
        info: SessionInfo,
        marked: bool,
    ) -> Self {
        let blobs = store.0.blobs.clone();
        agent.knows_sizes(Arc::new(move |id| blobs.size(id)));
        Self {
            agent,
            file,
            listed: info.changed,
            info,
            marked,
            held_back: HeldBack::default(),
            store,
            _ticket: ticket,
        }
    }

    /// Passes the input to the agent, saves what follows from it, and only then returns what to
    /// do and to show.
    ///
    /// If saving fails, for example because the disk is full, the input isn't lost: call
    /// [`Session::save_again`] later. Until then, tell the sender that it didn't work.
    pub fn handle(&mut self, now: Timestamp, input: Input) -> Result<Output, StoreError> {
        self.handle_for(None, now, input)
    }

    /// See [`Agent::handle_for`].
    pub fn handle_for(
        &mut self,
        by: Option<GrantId>,
        now: Timestamp,
        input: Input,
    ) -> Result<Output, StoreError> {
        self.handle_and_say(by, now, input, |_, _| None)
    }

    /// The same. If this ends a turn, `say` can add something to it, see [`Step::say_at_end`].
    pub fn handle_and_say(
        &mut self,
        by: Option<GrantId>,
        now: Timestamp,
        input: Input,
        say: impl FnMut(PromptId, &TurnEnd) -> Option<Changed>,
    ) -> Result<Output, StoreError> {
        let mut step = self.agent.handle_for(by, now, input);
        step.say_at_end(say);
        self.save(step)
    }

    /// Tries again to save what couldn't be saved, and returns everything that was held back.
    /// Its answer is always `Ok`.
    pub fn save_again(&mut self) -> Result<Output, StoreError> {
        self.save(Step {
            records: Vec::new(),
            output: Output {
                answer: Ok(Taken::Done),
                events: Vec::new(),
                actions: Vec::new(),
            },
        })
    }

    pub(crate) fn save(&mut self, step: Step) -> Result<Output, StoreError> {
        let Output {
            answer,
            events,
            actions,
        } = step.output;
        self.held_back.records.extend(step.records);
        self.held_back.events.extend(events);
        self.held_back.actions.extend(actions);
        self.save_records()?;
        let HeldBack {
            events, actions, ..
        } = std::mem::take(&mut self.held_back);
        Ok(Output {
            answer,
            events,
            actions,
        })
    }

    fn save_records(&mut self) -> Result<(), StoreError> {
        let is_unfinished = self.agent.is_unfinished();
        let has_moved = self.held_back.has_moved;
        if has_moved || !self.held_back.records.is_empty() {
            let mut info = self.info.clone();
            // Nobody has done anything if it was only kept in the server's cache, if a command has asked a model something,
            // or if the host has found out more.
            let is_change = |entry: &&Entry| {
                let is_none = matches!(
                    entry.record,
                    Record::Refreshing { .. }
                        | Record::Refreshed { .. }
                        | Record::Spent { .. }
                        | Record::Changed(_)
                );
                !is_none
            };
            let mut changes = self.held_back.records.iter().filter(is_change);
            info.changed = changes.next_back().map_or(info.changed, |last| last.at);
            info.status = self.agent.status();
            info.grants = self.agent.grants();
            // In this order: a crash in between may leave a mark without a reason, but no reason
            // without a mark.
            self.mark(Care::Sync)?;
            let records = &self.held_back.records;
            self.file.append(records, &info, is_unfinished, has_moved)?;
            self.held_back.records.clear();
            self.held_back.has_moved = false;
            let is_news =
                info.status != self.info.status || info.changed.since(self.listed) >= LIST_REFRESH;
            self.info = info;
            if is_news && is_unfinished {
                self.update_index();
            }
        }
        if self.marked && !is_unfinished {
            self.marked = false;
            self.update_index();
        }
        Ok(())
    }

    fn update_index(&mut self) {
        self.store.update_index(&self.info, self.marked);
        self.listed = self.info.changed;
    }

    fn mark(&mut self, care: Care) -> Result<(), StoreError> {
        if !self.marked {
            self.store.index().mark(self.info.id, care)?;
            self.marked = care == Care::Sync;
        }
        Ok(())
    }

    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// Counts from the next request on.
    pub fn set_setup(&mut self, setup: Setup) {
        self.agent.set_setup(setup);
    }

    /// See [`Agent::consults`].
    pub fn consults(&mut self, consults: bool) {
        self.agent.consults(consults);
    }

    /// See [`Agent::keeps_cache`].
    pub fn keeps_cache(&mut self, keeps: bool) {
        self.agent.keeps_cache(keeps);
    }

    pub fn info(&self) -> &SessionInfo {
        &self.info
    }

    pub fn set_title(&mut self, title: String, care: Care) -> Result<(), StoreError> {
        self.mark(care)?;
        self.file.set_title(&title, care)?;
        self.info.title = title;
        self.show_info();
        Ok(())
    }

    /// Lets the agent work in another folder from now on, with this setup, see [`Input::Moved`]. What the host notes
    /// about that in its [own values](SessionInfo::extra) is saved together with it.
    /// While a turn is running, this is refused.
    pub fn move_to(
        &mut self,
        now: Timestamp,
        folder: PathBuf,
        setup: Setup,
        extra: BTreeMap<String, Value>,
    ) -> Result<Output, StoreError> {
        if self.agent.turn().is_some() {
            let answer = Err(Refusal::Busy);
            return Ok(Output {
                answer,
                events: Vec::new(),
                actions: Vec::new(),
            });
        }
        let from = std::mem::replace(&mut self.info.folder, folder.clone());
        self.info.extra.extend(extra);
        self.agent.set_setup(setup);
        self.held_back.has_moved = true;
        let step = self.agent.handle(now, Input::Moved { from, to: folder });
        self.save(step)
    }

    /// Changes one of the [host's own values](SessionInfo::extra). `None` removes it.
    pub fn set_extra(
        &mut self,
        key: &str,
        value: Option<Value>,
        care: Care,
    ) -> Result<(), StoreError> {
        self.mark(care)?;
        self.file.set_extra(key, value.as_ref(), care)?;
        match value {
            Some(value) => drop(self.info.extra.insert(key.to_owned(), value)),
            None => drop(self.info.extra.remove(key)),
        }
        self.show_info();
        Ok(())
    }

    /// Whether a power cut could still undo something that was [saved quickly](Care::Quick).
    pub fn is_at_risk(&self) -> bool {
        self.file.is_at_risk()
    }

    /// From now on, it can't any more. Waits for the disk, but not for anybody who has the file locked. Then it's for
    /// later.
    pub fn settle(&mut self) -> Result<(), StoreError> {
        self.file.settle()
    }

    fn show_info(&mut self) {
        // What's held back isn't in the file yet, so somebody has to look at it again.
        let is_unfinished = self.agent.is_unfinished() || !self.held_back.records.is_empty();
        self.store.update_index(&self.info, is_unfinished);
        self.listed = self.info.changed;
        self.marked &= is_unfinished;
    }

    /// The same as [`Reader::cost`](crate::Reader::cost), but it doesn't have to open the file for that. On Windows, a
    /// virus scanner looks at a file again when somebody opens it after a change, and that takes much longer than the
    /// rest.
    pub fn cost(&self) -> Result<Option<Spent>, StoreError> {
        read_cost(self.file.db())
    }

    /// The same as [`Reader::times_kept`](crate::Reader::times_kept).
    pub fn times_kept(&self) -> Result<Vec<Kept>, StoreError> {
        read_times_kept(self.file.db())
    }

    /// The running turn, including the reply that's still being written. Large outputs are left
    /// out, see [`Reader::turn`](crate::Reader::turn).
    pub fn running_turn(&self) -> Result<Option<Turn>, StoreError> {
        let Some(id) = self.agent.turn() else {
            return Ok(None);
        };
        let turn = read_turn(self.file.db(), id)?;
        Ok(turn.map(|mut turn| {
            turn.items.extend(self.agent.unsaved_items());
            turn
        }))
    }
}
