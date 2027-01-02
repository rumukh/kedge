//! Where a simulated session is saved.

use std::{cell::RefCell, rc::Rc, sync::Arc};

use sepulkit_core::{
    agent::{
        Action, Agent, Changed, Entry, Input, Kept, KnownPrompt, ModelChoice, Output, Record,
        Saved, Setup, Step, TimesKept, Turn,
    },
    id::{ExecutionId, GrantId, PromptId, SessionId},
    message::{Part, UserMessage},
    time::Timestamp,
};
use sepulkit_store::{NewSession, Reader, Session, Store};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

use crate::fakes::size_of;

pub const SESSION: SessionId = SessionId(Uuid::from_u128(0x5e55));

/// No model ever gets this.
pub const ONLY_FOR_PEOPLE: &str = "only for people";

/// What a host has to say about a turn at its end. About some, there's nothing to say.
pub fn what_has_changed(turn: PromptId) -> Option<Changed> {
    let extra = json!({ "title": ONLY_FOR_PEOPLE, "is_looking": knows_it_late(turn) });
    (turn.0.as_u128() % 3 > 0).then(|| Changed {
        turn,
        from: None,
        extra,
        is_late: false,
        all: format!("{ONLY_FOR_PEOPLE}: {turn}").into(),
    })
}

/// Whether it has more to say after that.
pub fn knows_it_late(turn: PromptId) -> bool {
    turn.0.as_u128() % 3 == 2
}

pub trait Disk {
    type Session: SavedSession;

    /// Whether the images of the conversation are there, too. They only pretend to be large.
    const HAS_IMAGES: bool;

    /// A host starts. The first one creates the session, with this model. It has taken these over from
    /// the last one.
    fn open(
        &mut self,
        model: &ModelChoice,
        setup: Setup,
        seed: u64,
        now: Timestamp,
        alive: Vec<ExecutionId>,
    ) -> (Self::Session, Output);

    /// All records from this one on, counted from zero.
    fn log(&self, first: usize) -> Vec<Entry>;

    /// A turn as someone sees it who opens the session now.
    fn turn(&self, id: PromptId) -> Turn;

    /// The times in which the conversation was only kept.
    fn times_kept(&self) -> Vec<Kept> {
        times_kept(&self.log(0))
    }

    /// What the list of sessions says without opening the session. Only while no host runs.
    fn may_be_unfinished(&self) -> bool;

    /// Everything it held is free again.
    fn host_died(&mut self);
}

/// The same, by looking at everything.
pub fn times_kept(log: &[Entry]) -> Vec<Kept> {
    let mut times = TimesKept::default();
    log.iter().for_each(|entry| times.see(entry));
    times.all()
}

pub trait SavedSession {
    fn handle(&mut self, by: Option<GrantId>, now: Timestamp, input: Input) -> Output;
    fn agent(&self) -> &Agent;
    fn set_setup(&mut self, setup: Setup);
    fn consults(&mut self, consults: bool);
    fn keeps_cache(&mut self, keeps: bool);
}

/// Ways to break a host. The checks have to notice every one of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sabotage {
    None,
    /// A prompt is acknowledged, but never saved.
    ForgetsPrompts,
    /// A prompt that's sent again after it has started counts as a new one.
    AcceptsTwice,
    /// After a crash, the command that was running runs again.
    RunsAgain,
    /// A result isn't saved.
    LosesResults,
    /// After a crash, the model gets other words than before.
    RewritesHistory,
    /// Something is done before it's saved.
    ActsFirst,
    /// What a lost device has sent goes on.
    TrustsForever,
    /// The agent doesn't hear that the user has changed their mind about the folder.
    KeepsOldRules,
    /// That something has ended in the background isn't saved.
    ForgetsEnds,
    /// It thinks that everything still goes on in the background after a crash.
    SeesGhosts,
    /// What was finished of a reply that has made way is gone after a crash.
    ForgetsThoughts,
    /// Nobody tells a reply that it has to make way.
    WritesOn,
}

/// A log in memory. It goes through JSON like on a real disk.
#[derive(Clone)]
pub struct Memory {
    log: Rc<RefCell<Vec<String>>>,
    sabotage: Sabotage,
}

pub struct MemorySession {
    agent: Agent,
    disk: Memory,
}

impl Memory {
    pub fn new(sabotage: Sabotage) -> Self {
        Self {
            log: Rc::default(),
            sabotage,
        }
    }

    fn save(&self, step: Step) -> Output {
        for entry in &step.records {
            let is_lost = match (&entry.record, self.sabotage) {
                (Record::PromptAccepted(_), Sabotage::ForgetsPrompts) => {
                    self.log.borrow().len().is_multiple_of(3)
                }
                (Record::CallEnded(ended), Sabotage::LosesResults) => ended.parts.len() == 1,
                (Record::CallStarted { .. }, Sabotage::ActsFirst)
                | (Record::BackgroundEnded { .. }, Sabotage::ForgetsEnds) => true,
                _ => false,
            };
            if !is_lost {
                let line = serde_json::to_string(entry).unwrap();
                self.log.borrow_mut().push(line);
            }
        }
        step.output
    }

    fn saved(&self, mut alive: Vec<ExecutionId>) -> Saved {
        let mut entries = self.log(0);
        match self.sabotage {
            Sabotage::RunsAgain => {
                let ended: Vec<_> = entries
                    .iter()
                    .filter_map(|entry| match &entry.record {
                        Record::CallEnded(ended) => Some(ended.call),
                        _ => None,
                    })
                    .collect();
                entries.retain(|entry| match &entry.record {
                    Record::CallStarted { call, .. } => ended.contains(call),
                    _ => true,
                });
            }
            Sabotage::RewritesHistory => {
                for entry in &mut entries {
                    if let Record::TurnStarted { message, .. } = &mut entry.record {
                        message.parts.push(Part::Text(String::new()));
                    }
                }
            }
            Sabotage::ForgetsThoughts => {
                for entry in &mut entries {
                    if let Record::Replied { reply, .. } = &mut entry.record
                        && reply.stop.is_made_way()
                    {
                        reply.native = None;
                    }
                }
            }
            _ => {}
        }
        let mut prompts: Vec<KnownPrompt> = Vec::new();
        for entry in &entries {
            match &entry.record {
                Record::CallEnded(ended) if self.sabotage == Sabotage::SeesGhosts => {
                    alive.push(ended.call);
                }
                Record::PromptAccepted(prompt) => {
                    prompts.retain(|known| known.id != prompt.id);
                    prompts.push(KnownPrompt {
                        id: prompt.id,
                        hash: KnownPrompt::hash_of(&prompt.message),
                        removed: false,
                    });
                }
                Record::PromptRemoved { id } => {
                    let known = prompts.iter_mut().find(|known| known.id == *id);
                    known.unwrap().removed = true;
                }
                _ => {}
            }
        }
        let is_stretch = |entry: &Entry| matches!(entry.record, Record::StretchStarted(_));
        let first = entries.iter().rposition(is_stretch).unwrap_or(0);
        Saved {
            prompts,
            entries: entries.split_off(first),
            alive,
        }
    }
}

impl Disk for Memory {
    type Session = MemorySession;

    const HAS_IMAGES: bool = true;

    fn open(
        &mut self,
        model: &ModelChoice,
        setup: Setup,
        seed: u64,
        now: Timestamp,
        alive: Vec<ExecutionId>,
    ) -> (MemorySession, Output) {
        let (mut agent, step) = if self.log.borrow().is_empty() {
            Agent::new(SESSION, model.clone(), setup, seed, now)
        } else {
            Agent::restore(SESSION, self.saved(alive), setup, seed, now).unwrap()
        };
        agent.knows_sizes(Arc::new(size_of));
        let output = self.save(step);
        let disk = self.clone();
        (MemorySession { agent, disk }, output)
    }

    fn log(&self, first: usize) -> Vec<Entry> {
        let log = self.log.borrow();
        let lines = log[first..].iter();
        lines.map(|it| serde_json::from_str(it).unwrap()).collect()
    }

    fn turn(&self, id: PromptId) -> Turn {
        Turn::from_entries(id, self.log(0)).expect("no such turn")
    }

    fn may_be_unfinished(&self) -> bool {
        true
    }

    fn host_died(&mut self) {}
}

impl SavedSession for MemorySession {
    fn handle(&mut self, by: Option<GrantId>, now: Timestamp, input: Input) -> Output {
        let input = match input {
            Input::TakeBack(_) if self.disk.sabotage == Sabotage::TrustsForever => {
                Input::TakeBack(Vec::new())
            }
            Input::Prompt(mut prompt) if self.disk.sabotage == Sabotage::AcceptsTwice => {
                let start = format!("\"turn_started\":{{\"turn\":\"{}\"", prompt.id);
                if self.disk.log.borrow().iter().any(|it| it.contains(&start)) {
                    prompt.id = PromptId(Uuid::from_u128(prompt.id.0.as_u128() + now.0 as u128));
                }
                Input::Prompt(prompt)
            }
            input => input,
        };
        let mut step = self.agent.handle_for(by, now, input);
        step.say_at_end(|turn, _| what_has_changed(turn));
        if self.disk.sabotage == Sabotage::WritesOn {
            let is_told = |action: &Action| matches!(action, Action::MakeWay { .. });
            step.output.actions.retain(|action| !is_told(action));
        }
        self.disk.save(step)
    }

    fn agent(&self) -> &Agent {
        &self.agent
    }

    fn set_setup(&mut self, setup: Setup) {
        if self.disk.sabotage != Sabotage::KeepsOldRules {
            self.agent.set_setup(setup);
        }
    }

    fn consults(&mut self, consults: bool) {
        self.agent.consults(consults);
    }

    fn keeps_cache(&mut self, keeps: bool) {
        self.agent.keeps_cache(keeps);
    }
}

/// The real store in a temporary folder.
pub struct Files {
    /// These belong to the host that's running.
    store: Option<Store>,
    reader: RefCell<Option<Reader>>,
    /// Goes last, because Windows doesn't delete open files.
    folder: TempDir,
}

pub struct FileSession {
    session: Option<Session>,
}

impl Files {
    pub fn new() -> Self {
        Self {
            store: None,
            reader: RefCell::default(),
            // Not the system's folder for temporary files, because that may be on a slow disk.
            folder: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
        }
    }

    fn read<T>(&self, what: impl FnOnce(&Reader) -> T) -> T {
        let mut reader = self.reader.borrow_mut();
        what(reader.get_or_insert_with(|| self.store().read(SESSION).unwrap()))
    }

    fn store(&self) -> Store {
        match &self.store {
            Some(store) => store.clone(),
            None => Store::open_for_simulation(self.folder.path(), 1).unwrap(),
        }
    }
}

impl Disk for Files {
    type Session = FileSession;

    const HAS_IMAGES: bool = false;

    fn open(
        &mut self,
        model: &ModelChoice,
        setup: Setup,
        seed: u64,
        now: Timestamp,
        alive: Vec<ExecutionId>,
    ) -> (FileSession, Output) {
        self.store = None;
        let store = Store::open_for_simulation(self.folder.path(), seed).unwrap();
        let (session, output) = if store.list().unwrap().is_empty() {
            let new = NewSession {
                id: SESSION,
                title: "Simulation".into(),
                folder: "somewhere".into(),
                model: model.clone(),
            };
            let mut session = store.create(new, setup, now).unwrap();
            let nothing = session.save_again().unwrap();
            (session, nothing)
        } else {
            store.session_with(SESSION, setup, now, alive).unwrap()
        };
        self.store = Some(store);
        let session = Some(session);
        (FileSession { session }, output)
    }

    fn log(&self, first: usize) -> Vec<Entry> {
        self.read(|reader| reader.log(first as i64 + 1).unwrap())
    }

    fn turn(&self, id: PromptId) -> Turn {
        self.read(|reader| reader.turn(id).unwrap().expect("no such turn"))
    }

    fn times_kept(&self) -> Vec<Kept> {
        self.read(|reader| reader.times_kept().unwrap())
    }

    fn may_be_unfinished(&self) -> bool {
        self.store().unfinished().unwrap().contains(&SESSION)
    }

    fn host_died(&mut self) {
        self.reader.take();
        self.store = None;
    }
}

impl SavedSession for FileSession {
    fn handle(&mut self, by: Option<GrantId>, now: Timestamp, input: Input) -> Output {
        let session = self.session.as_mut().unwrap();
        let say = |turn, _: &_| what_has_changed(turn);
        session.handle_and_say(by, now, input, say).unwrap()
    }

    fn agent(&self) -> &Agent {
        self.session.as_ref().unwrap().agent()
    }

    fn set_setup(&mut self, setup: Setup) {
        self.session.as_mut().unwrap().set_setup(setup);
    }

    fn consults(&mut self, consults: bool) {
        self.session.as_mut().unwrap().consults(consults);
    }

    fn keeps_cache(&mut self, keeps: bool) {
        self.session.as_mut().unwrap().keeps_cache(keeps);
    }
}

pub fn text_of(message: &UserMessage) -> String {
    let texts = message.parts.iter().filter_map(|part| match part {
        Part::Text(text) => Some(text.as_str()),
        Part::Image { .. } | Part::File { .. } => None,
    });
    texts.collect()
}
