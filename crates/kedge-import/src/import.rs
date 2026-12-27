//! Imports one session, for the first time or once more.
//!
//! What was imported stays as it is, and only what's new is added. Two things can get in the way:
//!
//! - **The user has gone on with the session in Kedge.** Then what's new in Copilot doesn't fit any
//!   more. It goes into a copy of the session, which has everything from Copilot. From then on,
//!   that copy is the one that gets what's new.
//! - **The user has gone back to an earlier prompt in Copilot.** Then a part of what was imported
//!   isn't in Copilot any more. The session is imported from the start, and what it was before
//!   stays as a [branch](Branch) of it.
//!
//! A session may not be finished when it's imported. So the last records are only true for now:
//! the results of calls that have none, the end of the turn, and what the agent needs to go on.
//! The next import takes them back first.

use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry as Slot},
    ops::ControlFlow,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use kedge_core::{
    agent::{Adoption, Entry, Limits, ModelChoice, Record, Status, Stretch, TurnEnd},
    blob::BlobId,
    id::SessionId,
    message::{Part, UserMessage},
};
use kedge_store::{Branch, Import, Origin, Recording, SessionInfo, Since, Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ImportError, Imported, Models, Progress, Source, What,
    convert::{About, Converter, Ending, Output, State},
    copilot::Listed,
    journal::{Bookmark, Journal, JournalError, Line, Lines},
    names, words,
};

/// Counts the changes to the converter that make a difference. If it was a lower one, the session
/// is imported from the start.
pub(crate) const VERSION: u32 = 1;

/// How many records are written at once.
const BATCH: usize = 200;

/// How often the caller hears about the progress.
const REPORT: Duration = Duration::from_millis(100);

/// If nobody waits for it, an import works for this long and then rests for as long. So even a
/// busy computer hardly notices it. An unimportant thread would be the usual way, but on a computer
/// that's always busy, it would never get on, and others might wait for what it holds.
const WORK: Duration = Duration::from_millis(10);
const LONGEST_REST: Duration = Duration::from_millis(100);

/// What an import leaves for the next one, in the file of the session. All versions have to be
/// able to read this, except for the state.
#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    bookmark: Bookmark,
    /// The number of the first record that's only true for now, and of the last one of all.
    tail: i64,
    last: i64,
    state: Value,
}

impl Saved {
    /// `None` if it's from another version.
    fn state(&self) -> Option<State> {
        let state = State::deserialize(&self.state);
        state.ok().filter(|_| self.version == VERSION)
    }
}

/// The same for the conversation with a sub-agent.
#[derive(Serialize, Deserialize)]
struct SavedBranch {
    /// It has everything up to this event. That can be more than the session has, see
    /// [`kedge_store::Import`].
    events: u64,
    tail: i64,
}

/// What an import needs to know.
pub(crate) struct Task<'a> {
    pub store: &'a Store,
    pub listed: &'a Listed,
    pub models: &'a Models,
    pub limits: Limits,
}

/// Is told how far it is, and can stop it.
pub(crate) type Watch<'a> = &'a mut dyn FnMut(Progress) -> ControlFlow<()>;

impl Task<'_> {
    /// Somebody waits for it as soon as `is_urgent` is set.
    pub fn run(&self, is_urgent: &AtomicBool, watch: Watch<'_>) -> Result<Imported, ImportError> {
        const ATTEMPTS: usize = 3;
        let mut pace = Pace {
            watch,
            is_urgent,
            reported: None,
            rested: Instant::now(),
        };
        for _ in 0..ATTEMPTS {
            match self.try_to_run(&mut pace) {
                // Copilot has changed something that was already read.
                Err(ImportError::Changing) => {}
                result => return result,
            }
        }
        Err(ImportError::Changing)
    }

    fn try_to_run(&self, pace: &mut Pace<'_>) -> Result<Imported, ImportError> {
        let journal = Journal::find(&self.listed.place)?;
        for copy in 0.. {
            let id = SessionId(names::session_id(&self.listed.name, copy));
            let import = self.store.import(id)?;
            let target = Target { id, copy };
            let Some(session) = import.session()? else {
                let session = import.new_session()?;
                return self.import_all(&import, &target, session, journal, None, pace);
            };
            let Some(Value::Object(saved)) = session.state()? else {
                // It has nothing to do with Copilot.
                continue;
            };
            // A newer version of Kedge knows better.
            let saved = Saved::deserialize(Value::Object(saved)).ok();
            let saved = saved.filter(|saved| saved.version <= VERSION);
            let saved = saved.ok_or(ImportError::Newer)?;
            let state = saved.state();
            let model = match session.since(saved.last)? {
                Since::Nothing => None,
                Since::Model(model) => Some(model),
                Since::More if self.has_news(&saved, state, &journal, pace)? => continue,
                Since::More => return target.unchanged(&session),
            };
            let lines = Lines::from(journal.clone(), &saved.bookmark)?;
            let Some((lines, state)) = lines.zip(state) else {
                return self.import_again(&import, &target, session, journal, model, pace);
            };
            let tail = saved.tail;
            return self.go_on(&import, &target, session, lines, (state, tail), model, pace);
        }
        Err(ImportError::NotFound)
    }

    /// Adds what's new.
    #[allow(clippy::too_many_arguments)]
    fn go_on(
        &self,
        import: &Import,
        target: &Target,
        mut session: Recording<'_>,
        mut lines: Lines,
        (state, tail): (State, i64),
        model: Option<ModelChoice>,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let before = session.info()?.unwrap_or_else(|| self.info(target));
        let known = Source::of(&before);
        session.take_back(tail)?;
        let events = state.events;
        let mut converter = self.converter(state);
        let mut writer = Writer::new(self.store, import, session);
        read_all(&mut lines, &mut converter, &mut writer, pace)?;
        let is_same = known.is_some_and(|known| known.title == self.listed.title);
        // Without any news, only the stamp isn't the same. If it stayed as it is, somebody would
        // look into the log again and again.
        let what = match converter.state.events == events && is_same {
            true => What::Unchanged,
            false => What::Updated,
        };
        self.finish(target, writer, converter, &lines, Some(before), model, what)
    }

    /// Imports everything.
    fn import_all(
        &self,
        import: &Import,
        target: &Target,
        session: Recording<'_>,
        journal: Journal,
        before: Option<SessionInfo>,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let mut lines = Lines::new(journal);
        let mut converter = self.converter(State::default());
        let mut writer = Writer::new(self.store, import, session);
        read_all(&mut lines, &mut converter, &mut writer, pace)?;
        let what = if target.copy > 0 {
            What::Copied
        } else {
            What::New
        };
        self.finish(target, writer, converter, &lines, before, None, what)
    }

    /// Imports everything once more, because what's there isn't the start of it any more.
    fn import_again(
        &self,
        import: &Import,
        target: &Target,
        old: Recording<'_>,
        journal: Journal,
        model: Option<ModelChoice>,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let before = old.info()?;
        let old_turns = old.turns()?;
        let old_branches = old.branches()?;
        // It has to be closed before it's replaced.
        drop(old);

        let mut lines = Lines::new(journal);
        let mut converter = self.converter(State::default());
        let mut writer = Writer::new(self.store, import, import.new_session()?);
        read_all(&mut lines, &mut converter, &mut writer, pace)?;

        writer.main.flush()?;
        let turns: HashSet<_> = writer.main.recording.turns()?.into_iter().collect();
        let kept = old_turns.iter().take_while(|turn| turns.contains(turn));
        let kept = kept.count();
        // If a sub-agent is still in the log, this gets replaced in the end.
        for branch in &old_branches {
            writer.main.recording.add_branch(branch)?;
        }
        if let (Some(lost), Some(before)) = (old_turns.get(kept), &before) {
            let name = format!("left {lost}");
            let branch = Branch {
                id: SessionId(names::session_id(
                    &format!("{}\0{name}", self.listed.name),
                    0,
                )),
                title: words::LEFT.into(),
                origin: Origin::Left {
                    after: kept.checked_sub(1).map(|last| old_turns[last]),
                },
                created: before.created,
                changed: before.changed,
            };
            import.keep_as_branch(&branch)?;
            writer.main.recording.add_branch(&branch)?;
        }
        self.finish(
            target,
            writer,
            converter,
            &lines,
            before,
            model,
            What::Updated,
        )
    }

    /// Whether Copilot has anything new that the user would see.
    fn has_news(
        &self,
        saved: &Saved,
        state: Option<State>,
        journal: &Journal,
        pace: &mut Pace<'_>,
    ) -> Result<bool, ImportError> {
        let Some(mut lines) = Lines::from(journal.clone(), &saved.bookmark)? else {
            return Ok(true);
        };
        let Some(state) = state else {
            // This version can't tell what the new lines mean.
            return Ok(lines.progress() < lines.size());
        };
        let mut converter = self.converter(state);
        let mut news = News(false);
        read_all(&mut lines, &mut converter, &mut news, pace)?;

        Ok(news.0)
    }

    fn converter(&self, state: State) -> Converter<'_> {
        let folder = self.listed.folder.to_string_lossy();
        Converter::new(state, &self.listed.name, &folder, self.models)
    }

    fn info(&self, target: &Target) -> SessionInfo {
        SessionInfo {
            id: target.id,
            title: self.listed.title.clone(),
            folder: self.listed.folder.clone(),
            created: self.listed.created,
            changed: self.listed.changed,
            status: Status::Idle,
            extra: BTreeMap::new(),
        }
    }

    /// Adds what the conversations need at the end, and makes everything count.
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        target: &Target,
        mut writer: Writer<'_>,
        converter: Converter<'_>,
        lines: &Lines,
        before: Option<SessionInfo>,
        model: Option<ModelChoice>,
        what: What,
    ) -> Result<Imported, ImportError> {
        let state = &converter.state;
        if state.main.turn.is_none() && state.totals.turns == 0 {
            return Err(ImportError::Empty);
        }

        for agent in &converter.changed {
            let ending = converter.ending(Some(agent));
            let Some(talk) = state.agents.get(agent) else {
                continue;
            };
            let (Some(about), Some(_)) = (&talk.about, &ending.turn) else {
                continue;
            };
            let branch = writer.branch(about)?;
            branch.flush()?;
            let tail = branch.recording.last()? + 1;
            branch.recording.add(&ending.calls)?;
            branch.recording.add(ending.end.as_slice())?;
            writer.main.recording.add_branch(&Branch {
                id: about.id,
                title: about.title.clone(),
                origin: Origin::Agent { call: about.call },
                created: about.created,
                changed: talk.changed,
            })?;
            let info = SessionInfo {
                id: about.id,
                title: about.title.clone(),
                folder: self.listed.folder.clone(),
                created: about.created,
                changed: talk.changed,
                status: status(&ending),
                extra: BTreeMap::new(),
            };
            let saved = SavedBranch {
                events: state.events,
                tail,
            };
            if let Some(branch) = writer.branches.remove(&about.id) {
                branch.recording.finish(&info, &json!(saved))?;
            }
        }

        let ending = converter.ending(None);
        let mut main = writer.main;
        main.flush()?;
        let mut session = main.recording;
        let tail = session.last()? + 1;
        session.add(&ending.calls)?;
        let adopted = model.clone().unwrap_or_else(|| converter.model());
        let stretch = self.adopt(&session, &ending, adopted)?;
        let at = ending.end.as_ref().map_or(state.main.changed, |end| end.at);
        let record = Record::StretchStarted(Box::new(stretch));
        // The end of the turn has to be its last record.
        session.add(&[Entry { at, record }])?;
        session.add(ending.end.as_slice())?;
        let chosen = model.map(Record::ModelChosen);
        session.add(chosen.map(|record| Entry { at, record }).as_slice())?;

        let source = Source {
            from: crate::COPILOT.into(),
            name: self.listed.name.clone(),
            client: self.listed.client,
            title: self.listed.title.clone(),
            copy: target.copy,
            copy_of: self.listed.copy_of.clone(),
            changed: state.main.changed,
            totals: state.sum_up(),
            stamp: self.listed.stamp,
            version: VERSION,
        };
        let mut info = self.info(target);
        let title = |title: &str| words::title(title, state.first_words.as_deref(), target.copy);
        info.title = title(&self.listed.title);
        if let Some(before) = before {
            // If the user has changed the title in Kedge, it stays.
            let known = Source::of(&before);
            if known.is_none_or(|known| title(&known.title) != before.title) {
                info.title = before.title;
            }
            info.extra = before.extra;
        }
        info.changed = state.main.changed;
        info.status = status(&ending);
        let totals = source.totals.clone();
        info.extra.insert(Source::KEY.into(), json!(source));
        let saved = Saved {
            version: VERSION,
            bookmark: lines.bookmark(),
            tail,
            last: session.last()?,
            state: json!(converter.state),
        };
        session.finish(&info, &json!(saved))?;
        Ok(Imported {
            session: target.id,
            what,
            totals,
        })
    }

    /// What the agent gets when the user goes on with this session.
    fn adopt(
        &self,
        session: &Recording<'_>,
        ending: &Ending,
        model: ModelChoice,
    ) -> Result<Stretch, ImportError> {
        let blobs = self.store.blobs();
        let image_size = |blob: &BlobId| Some(blobs.read(blob).ok()?.len() as u64);
        let mut adoption = Adoption::new(words::COPILOT, model, &self.limits, &image_size);
        let summarised = session.newest_stretch()?;
        let summary = summarised.as_ref().and_then(Stretch::summary_text);
        if let Some(summary) = summary {
            adoption = adoption.with_summary(summary);
        }
        let is_cleared = summary.is_some_and(|summary| summary.starts_with(words::CLEARED));
        // It's added later, because it has to be the last record of the turn.
        if let Some(end) = &ending.end {
            let _ = adoption.add(end.clone());
        }
        let mut oldest = None;
        session.go_back(|mut entry| {
            let mut turn = None;
            match &mut entry.record {
                Record::StretchStarted(_) => return ControlFlow::Break(()),
                Record::TurnStarted {
                    turn: id,
                    message,
                    extra,
                    ..
                } => {
                    turn = Some(*id);
                    name_sender(message, extra);
                }
                _ => {}
            }
            adoption.add(entry)?;
            oldest = turn.or(oldest);
            ControlFlow::Continue(())
        })?;

        /// How many prompts are read at once.
        const PAGE: usize = 50;
        let mut before = oldest;
        let mut has_more = !is_cleared;
        while has_more {
            let heads = session.heads(before, PAGE)?;
            has_more = heads.len() == PAGE;
            before = heads.first().map(|head| head.id);
            for mut head in heads.into_iter().rev() {
                name_sender(&mut head.message, &head.extra);
                if adoption.add_older_prompt(head.message).is_break() {
                    has_more = false;
                    break;
                }
            }
        }
        Ok(adoption.finish(ending.turn))
    }
}

/// The session that gets everything.
struct Target {
    id: SessionId,
    copy: u32,
}

impl Target {
    fn unchanged(&self, session: &Recording<'_>) -> Result<Imported, ImportError> {
        let source = session.info()?.and_then(|info| Source::of(&info));
        Ok(Imported {
            session: self.id,
            what: What::Unchanged,
            totals: source.map(|source| source.totals).unwrap_or_default(),
        })
    }
}

fn status(ending: &Ending) -> Status {
    match ending.end.as_ref().map(|entry| &entry.record) {
        Some(Record::TurnEnded {
            end: TurnEnd::Failed(_),
            ..
        }) => Status::Failed,
        _ => Status::Idle,
    }
}

/// Tells the caller how far it is, and lets others go first.
struct Pace<'a> {
    watch: Watch<'a>,
    /// Somebody waits for the result.
    is_urgent: &'a AtomicBool,
    reported: Option<Instant>,
    rested: Instant,
}

impl Pace<'_> {
    /// Has to be called often.
    fn keep(&mut self, lines: &Lines) -> Result<(), ImportError> {
        if self.reported.is_none_or(|at| at.elapsed() >= REPORT) {
            self.reported = Some(Instant::now());
            let progress = Progress {
                done: lines.progress(),
                total: lines.size(),
            };
            if (self.watch)(progress).is_break() {
                return Err(ImportError::Stopped);
            }
        }
        let worked = self.rested.elapsed();
        if worked >= WORK {
            if !self.is_urgent.load(Ordering::Relaxed) {
                thread::sleep(worked.min(LONGEST_REST));
            }
            self.rested = Instant::now();
        }
        Ok(())
    }
}

/// Gives all lines that are left to the converter.
fn read_all(
    lines: &mut Lines,
    converter: &mut Converter<'_>,
    output: &mut impl Count,
    pace: &mut Pace<'_>,
) -> Result<(), ImportError> {
    loop {
        pace.keep(lines)?;
        output.next_event(converter.state.events + 1);
        let takes_repeated = lines.repeats_what_is_missing();
        match lines.next() {
            Ok(Some(Line::Text(line))) => converter.read(line, takes_repeated, output)?,
            Ok(Some(Line::Broken)) => converter.skip_broken(),
            Ok(None) => return Ok(()),
            Err(JournalError::Changed) => {
                // Maybe the file has only got another name. Then the place is still there.
                let journal = Journal::find(lines.folder())?;
                match Lines::from(journal, &lines.bookmark())? {
                    Some(found) => *lines = found,
                    None => return Err(ImportError::Changing),
                }
            }
            Err(JournalError::Disk(error)) => return Err(error.into()),
        }
    }
}

/// An output that wants to know which event it's about.
trait Count: Output {
    fn next_event(&mut self, number: u64);
}

/// Only finds out whether there's anything at all.
struct News(bool);

impl Output for News {
    fn add(&mut self, _: Option<&About>, _: Entry) -> Result<(), ImportError> {
        self.0 = true;
        Ok(())
    }

    fn save_image(&mut self, _: &[u8]) -> Result<BlobId, ImportError> {
        Ok(BlobId(String::new()))
    }

    fn has_image(&self, _: &BlobId, _: Option<u64>) -> bool {
        true
    }
}

impl Count for News {
    fn next_event(&mut self, _: u64) {}
}

/// Writes the session and the conversations with its sub-agents.
struct Writer<'a> {
    store: &'a Store,
    import: &'a Import,
    main: Conversation<'a>,
    branches: BTreeMap<SessionId, Conversation<'a>>,
    event: u64,
}

struct Conversation<'a> {
    recording: Recording<'a>,
    /// What's still to be written.
    entries: Vec<Entry>,
    /// It already has everything up to this event.
    events: u64,
}

impl<'a> Conversation<'a> {
    fn new(recording: Recording<'a>, events: u64) -> Self {
        Self {
            recording,
            entries: Vec::with_capacity(BATCH),
            events,
        }
    }

    fn add(&mut self, entry: Entry) -> Result<(), ImportError> {
        self.entries.push(entry);
        if self.entries.len() >= BATCH {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ImportError> {
        self.recording.add(&self.entries)?;
        self.entries.clear();
        Ok(())
    }
}

impl<'a> Writer<'a> {
    fn new(store: &'a Store, import: &'a Import, session: Recording<'a>) -> Self {
        Self {
            store,
            import,
            main: Conversation::new(session, 0),
            branches: BTreeMap::new(),
            event: 0,
        }
    }

    /// Opens or creates the file for a sub-agent.
    fn branch(&mut self, about: &About) -> Result<&mut Conversation<'a>, ImportError> {
        let slot = match self.branches.entry(about.id) {
            Slot::Occupied(slot) => return Ok(slot.into_mut()),
            Slot::Vacant(slot) => slot,
        };
        // If the session is new, whatever is there is left over from something else.
        let is_new = self.main.recording.info()?.is_none();
        let known = if is_new {
            None
        } else {
            self.import.branch(about.id)?
        };
        if let Some(mut recording) = known
            && let Some(saved) = recording.state()?
            && let Ok(saved) = SavedBranch::deserialize(saved)
        {
            recording.take_back(saved.tail)?;
            return Ok(slot.insert(Conversation::new(recording, saved.events)));
        }
        let recording = self.import.new_branch(about.id)?;
        Ok(slot.insert(Conversation::new(recording, 0)))
    }
}

impl Output for Writer<'_> {
    fn add(&mut self, agent: Option<&About>, entry: Entry) -> Result<(), ImportError> {
        let event = self.event;
        let conversation = match agent {
            Some(about) => self.branch(about)?,
            None => &mut self.main,
        };
        if event <= conversation.events {
            return Ok(());
        }
        conversation.add(entry)
    }

    fn save_image(&mut self, content: &[u8]) -> Result<BlobId, ImportError> {
        self.store.blobs().write(content).map_err(ImportError::Save)
    }

    fn has_image(&self, id: &BlobId, size: Option<u64>) -> bool {
        let has_size = size.is_some_and(|size| self.store.has_blob(id, size));
        has_size || self.store.blobs().read(id).is_ok()
    }
}

impl Count for Writer<'_> {
    fn next_event(&mut self, number: u64) {
        self.event = number;
    }
}

/// Tells the model if a prompt wasn't written by the user.
fn name_sender(message: &mut UserMessage, extra: &Value) {
    let from = &extra["from"];
    let Some(kind) = from["kind"].as_str() else {
        return;
    };
    let text = words::sender(kind, from["name"].as_str());
    message.parts.insert(0, Part::Text(text));
}
