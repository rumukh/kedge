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
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry as Slot},
    ops::ControlFlow,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use kedge_core::{
    agent::{Adoption, Entry, Limits, ModelChoice, Record, Status, Stretch, TurnEnd},
    blob::BlobId,
    id::{PromptId, SessionId},
    message::{Part, UserMessage},
};
use kedge_store::{Branch, Import, Origin, Recording, SessionInfo, Since, Store, StoreError};
use kedge_tools::pictures;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ImportError, Imported, Models, Progress, Source, What,
    choice::Choice,
    convert::{About, Converter, Copied, Ending, ImageFile, Output, State},
    copilot::{self, Listed},
    journal::{Bookmark, Journal, JournalError, Line, Lines},
    names, words,
};

/// Counts the changes to the converter that make a difference. If it was a lower one, the session
/// is imported from the start. The next one has to be higher than [`REVISION`] is by then, because
/// that's what a session says about itself.
pub(crate) const VERSION: u32 = 5;

/// The same for what only concerns how the agent goes on, and what earlier versions didn't look at.
/// If it was a lower one, nothing is imported once more, but the end of the session is brought up to
/// date. Never lower than [`VERSION`].
pub(crate) const REVISION: u32 = 5;

/// The first version whose [`State`] still means the same. So this one can tell whether anything is
/// new since then, although it would import the session from the start.
const SAME_STATE: u32 = 2;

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
    /// The title that the import has given it. If it has another one now, the user has changed it.
    title: String,
    /// The user has chosen this model in Kedge, but hasn't gone on with it yet.
    model: Option<ModelChoice>,
    state: Value,
    #[serde(default, skip_serializing_if = "Files::is_empty")]
    files: Files,
}

/// What has become of the images that were only files, by [`ImageFile::key`]. The next import from the
/// start may not find them any more. If one was missing, the same version leaves it at that, so that the
/// same log still leads to the same records.
type Files = BTreeMap<String, Option<Copied>>;

impl Saved {
    /// `None` if it's from another version.
    fn state(&self) -> Option<State> {
        self.any_state().filter(|_| self.version == VERSION)
    }

    /// Good enough to see what's new. `None` if this version doesn't understand it.
    fn any_state(&self) -> Option<State> {
        let state = State::deserialize(&self.state);
        state.ok().filter(|_| self.version >= SAME_STATE)
    }

    fn files(&self) -> Files {
        let mut files = self.files.clone();
        files.retain(|_, file| file.is_some() || self.version == VERSION);
        files
    }
}

/// The same for the conversation with a sub-agent.
#[derive(Serialize, Deserialize)]
struct SavedBranch {
    version: u32,
    tail: i64,
}

impl SavedBranch {
    fn of(recording: &Recording<'_>) -> Result<Option<Self>, StoreError> {
        let saved = recording.state()?.map(Self::deserialize);
        Ok(saved.and_then(Result::ok))
    }
}

/// What a session was before this import.
#[derive(Clone)]
struct Before {
    info: SessionInfo,
    /// See [`Saved::title`].
    title: String,
    /// See [`Saved::model`].
    model: Option<ModelChoice>,
}

/// What an earlier import has recorded, without its tail.
struct Old {
    turns: Vec<PromptId>,
    /// The number of the last record, and the record itself.
    last: i64,
    record: Option<String>,
    check: Check,
}

/// How to find out whether everything of an old recording is in a new one, too.
#[derive(Clone, Copy)]
enum Check {
    /// The same events always lead to the same records.
    Records,
    /// Another version may have made other records of them, but not other turns.
    Turns,
    /// Something is missing, but nobody can tell what.
    Doubt,
}

impl Check {
    /// `is_cut` says that a part of the log isn't there any more.
    fn new(version: u32, is_cut: bool) -> Self {
        match (version == VERSION, is_cut) {
            (true, _) => Self::Records,
            (false, false) => Self::Turns,
            (false, true) => Self::Doubt,
        }
    }
}

impl Old {
    fn of(recording: &Recording<'_>, tail: i64, check: Check) -> Result<Self, StoreError> {
        // These also say how large a model is, and that can change.
        let depends_on_models = |kind: &str| matches!(kind, "stretch_started" | "model_chosen");
        let mut last = tail;
        let record = loop {
            last -= 1;
            match recording.raw_record(last)? {
                Some((kind, _)) if depends_on_models(&kind) => {}
                record => break record.map(|(_, record)| record),
            }
        };
        Ok(Self {
            turns: recording.turns()?,
            last,
            record,
            check,
        })
    }

    fn is_in(&self, new: &Recording<'_>) -> Result<bool, StoreError> {
        Ok(match self.check {
            Check::Records => {
                let record = new.raw_record(self.last)?;
                record.map(|(_, record)| record) == self.record
            }
            Check::Turns => {
                let turns = new.turns()?;
                self.turns.iter().all(|turn| turns.contains(turn))
            }
            Check::Doubt => false,
        })
    }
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
    /// `newest` is the newest copy of the session that's there. Somebody waits for the result as
    /// soon as `is_urgent` is set.
    pub fn run(
        &self,
        newest: u32,
        is_urgent: &AtomicBool,
        watch: Watch<'_>,
    ) -> Result<Imported, ImportError> {
        const ATTEMPTS: usize = 3;
        let mut pace = Pace {
            watch,
            is_urgent,
            reported: None,
            rested: Instant::now(),
        };
        for _ in 0..ATTEMPTS {
            match self.try_to_run(newest, &mut pace) {
                // Copilot has changed something that was already read.
                Err(ImportError::Changing) => {}
                result => return result,
            }
        }
        Err(ImportError::Changing)
    }

    fn try_to_run(&self, newest: u32, pace: &mut Pace<'_>) -> Result<Imported, ImportError> {
        let journal = Journal::find(&self.listed.place)?;
        for copy in newest.. {
            let id = SessionId(names::session_id(&self.listed.name, copy));
            // This comes first, because nobody can import a session that's open in Kedge.
            if let Some((info, has_news)) = self.gone_on(id, &journal, pace)? {
                match has_news {
                    true => continue,
                    false => return Ok(unchanged(&info)),
                }
            }
            let import = self.store.import(id)?;
            let target = Target { id, copy };
            let Some(session) = import.session()? else {
                let session = import.new_session()?;
                return self.import_all(&import, &target, session, journal, pace);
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
                Since::Nothing => saved.model.clone(),
                Since::Model(model) => Some(model),
                // The user has only just done that. The next attempt sees it at once.
                Since::More => return Err(ImportError::Changing),
            };
            let before = Before {
                info: session.info()?.ok_or(StoreError::NotFound)?,
                title: saved.title.clone(),
                model,
            };
            // What's known is better than what couldn't be read this time.
            let listed = match Source::of(&before.info) {
                Some(source) if self.listed.is_uncertain => Listed {
                    changed: self.listed.changed,
                    stamp: self.listed.stamp,
                    ..Listed::known(self.listed.place.clone(), source, &before.info)
                },
                _ => self.listed.clone(),
            };
            let task = Task {
                store: self.store,
                listed: &listed,
                models: self.models,
                limits: self.limits.clone(),
            };
            let files = saved.files();
            let lines = Lines::from(journal.clone(), &saved.bookmark)?;
            let is_cut = lines.is_none() || journal.is_cut();
            let mut session = session;
            if let Some((lines, mut state)) = lines.zip(state).filter(|_| !import.is_torn()) {
                let before = before.clone();
                let source = Source::of(&before.info);
                if source.is_none_or(|source| source.version < REVISION) {
                    let patience = Duration::from_secs(10);
                    let choice = Choice::last_of(&journal, patience)?;
                    state.main.long_context = choice.and_then(|choice| choice.long_context);
                }
                match task.go_on(
                    &import,
                    &target,
                    session,
                    lines,
                    (state, saved.tail, files),
                    before,
                    pace,
                ) {
                    // For example because the log repeats something from before the bookmark. From
                    // the start, that's no problem.
                    Err(ImportError::Store(StoreError::Damaged(problem))) => {
                        tracing::warn!(problem, "couldn't add to an imported session");
                    }
                    result => return result,
                }
                session = import.session()?.ok_or(StoreError::NotFound)?;
            }
            return task.import_again(
                &import,
                &target,
                session,
                (saved, is_cut),
                journal,
                before,
                pace,
            );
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
        (state, tail, files): (State, i64, Files),
        before: Before,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let known = Source::of(&before.info);
        session.take_back(tail)?;
        let events = state.events;
        let mut converter = self.converter(state);
        let mut writer = Writer::new(self.store, import, session, files);
        read_all(&mut lines, &mut converter, &mut writer, pace)?;
        let is_same = known.is_some_and(|known| known.agrees_with(self.listed));
        // Without any news, only the stamp isn't the same. If it stayed as it is, somebody would
        // look into the log again and again.
        let what = match converter.state.events == events && is_same {
            true => What::Unchanged,
            false => What::Updated,
        };
        self.finish(target, writer, converter, &lines, Some(before), what)
    }

    /// Imports everything.
    fn import_all(
        &self,
        import: &Import,
        target: &Target,
        session: Recording<'_>,
        journal: Journal,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let mut lines = Lines::new(journal);
        let mut converter = self.converter(State::default());
        let mut writer = Writer::new(self.store, import, session, Files::new());
        read_all(&mut lines, &mut converter, &mut writer, pace)?;
        let what = if target.copy > 0 {
            What::Copied
        } else {
            What::New
        };
        self.finish(target, writer, converter, &lines, None, what)
    }

    /// Imports everything once more, because what's there isn't the start of it any more, or because
    /// nobody can go on with it.
    #[allow(clippy::too_many_arguments)]
    fn import_again(
        &self,
        import: &Import,
        target: &Target,
        old: Recording<'_>,
        (saved, is_cut): (Saved, bool),
        journal: Journal,
        before: Before,
        pace: &mut Pace<'_>,
    ) -> Result<Imported, ImportError> {
        let check = Check::new(saved.version, is_cut);
        let old_session = Old::of(&old, saved.tail, check)?;
        let old_branches = old.branches()?;
        // As long as it's open, nobody can write to it.
        drop(old);

        let mut lines = Lines::new(journal);
        let mut converter = self.converter(State::default());
        let mut writer = Writer::new(self.store, import, import.new_session()?, saved.files());
        read_all(&mut lines, &mut converter, &mut writer, pace)?;
        converter.state.check_content()?;
        writer.main.flush()?;
        // If a sub-agent is still in the log, this gets replaced in the end.
        for branch in &old_branches {
            writer.main.recording.add_branch(branch)?;
        }
        let old = (old_session, old_branches);
        self.keep_what_is_gone(
            import,
            &mut writer,
            &converter.state,
            old,
            &before.info,
            is_cut,
        )?;
        let what = What::Updated;
        self.finish(target, writer, converter, &lines, Some(before), what)
    }

    /// Usually the user has gone back in Copilot. What isn't in the log any more stays in branches.
    fn keep_what_is_gone(
        &self,
        import: &Import,
        writer: &mut Writer<'_>,
        state: &State,
        (session, branches): (Old, Vec<Branch>),
        info: &SessionInfo,
        is_cut: bool,
    ) -> Result<(), ImportError> {
        // The same history always gets the same ID, also after a crash.
        let id = |old: &Old, name: &str| {
            let history = old.record.as_deref().unwrap_or_default();
            let name = format!("{}\0left {name}\0{history}", self.listed.name);
            SessionId(names::session_id(&name, 0))
        };
        // Those that are still in the log, and whether they have done anything yet.
        let agents = state.agents.values();
        let agents = agents.filter_map(|talk| Some((talk.about.as_ref()?.id, talk.turn.is_some())));
        let agents: HashMap<SessionId, bool> = agents.collect();
        // The originals with what takes their place.
        let mut instead = Vec::new();
        for branch in &branches {
            let Some(has_begun) = agents.get(&branch.id) else {
                // Its file stays as it is.
                continue;
            };
            let new = writer.branches.get_mut(&branch.id);
            let is_there = |old: &Old| {
                let Some(new) = new else {
                    return Ok(false);
                };
                new.flush()?;
                new.recording.resume()?;
                let is_there = old.is_in(&new.recording);
                new.recording.pause()?;
                is_there
            };
            let kept = match if_readable(read_branch(import, branch.id, is_cut))?.flatten() {
                Some(old) if !is_there(&old)? => Some(Branch {
                    id: id(&old, &branch.id.to_string()),
                    title: words::before_going_back(&branch.title),
                    ..branch.clone()
                }),
                _ => None,
            };
            if !has_begun {
                // It gets a new file as soon as it does something.
                writer.main.recording.forget_branch(branch.id)?;
            }
            if let Some(kept) = kept
                && if_readable(import.keep(Some(branch.id), &kept, &[]))?.is_some()
            {
                instead.push((branch.id, kept));
            }
        }

        let mut kept: Vec<Branch> = instead.iter().map(|(_, kept)| kept.clone()).collect();
        let new = &writer.main.recording;
        if !session.is_in(new)? {
            let turns: HashSet<_> = new.turns()?.into_iter().collect();
            let common = session.turns.iter().take_while(|turn| turns.contains(turn));
            let left = Branch {
                id: id(&session, ""),
                title: words::LEFT.into(),
                origin: Origin::Left {
                    after: common.last().copied(),
                },
                created: info.created,
                changed: info.changed,
            };
            // Otherwise it's there since an attempt that broke off, and complete.
            if !branches.iter().any(|branch| branch.id == left.id) {
                import.keep(None, &left, &instead)?;
                kept.push(left);
            }
        }
        for branch in &kept {
            new.add_branch(branch)?;
        }
        // From here on, files are replaced. If Kedge dies then, the next attempt can't find out any
        // more what's missing. So the old session has to know it already.
        Ok(import.add_branches(&kept)?)
    }

    /// If the user has gone on with this session in Kedge, whether Copilot has anything new.
    fn gone_on(
        &self,
        id: SessionId,
        journal: &Journal,
        pace: &mut Pace<'_>,
    ) -> Result<Option<(SessionInfo, bool)>, ImportError> {
        // If it can't be read, whoever wants to write to it finds out why.
        let Ok(reader) = self.store.read(id) else {
            return Ok(None);
        };
        let saved = reader.import_state()?.map(Saved::deserialize);
        let saved = saved.and_then(Result::ok);
        let Some(saved) = saved.filter(|saved| saved.version <= VERSION) else {
            return Ok(None);
        };
        if reader.since(saved.last)? != Since::More {
            return Ok(None);
        }
        let info = reader.info()?;
        drop(reader);
        let has_news = self.has_news(&saved, saved.any_state(), journal, pace)?;
        Ok(Some((info, has_news)))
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
        match read_all(&mut lines, &mut converter, &mut news, pace) {
            // It has seen enough.
            Err(ImportError::Stopped) if news.0 => Ok(true),
            result => result.map(|()| false),
        }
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
            grants: Vec::new(),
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
        before: Option<Before>,
        what: What,
    ) -> Result<Imported, ImportError> {
        let state = &converter.state;
        state.check_content()?;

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
            branch.recording.resume()?;
            let tail = branch.recording.last()? + 1;
            branch.recording.add(&ending.loose_ends)?;
            branch.recording.add(ending.end.as_slice())?;
            writer.main.recording.add_branch(&Branch {
                id: about.id,
                title: about.title.clone(),
                origin: Origin::Agent {
                    call: about.call,
                    caller: about.caller,
                },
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
                grants: Vec::new(),
                extra: BTreeMap::new(),
            };
            let saved = SavedBranch {
                version: VERSION,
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
        session.add(&ending.loose_ends)?;
        let model = before.as_ref().and_then(|before| before.model.clone());
        let adopted = model.clone().unwrap_or_else(|| converter.model());
        let stretch = self.adopt(&session, &ending, adopted)?;
        let at = ending.end.as_ref().map_or(state.main.changed, |end| end.at);
        let record = Record::StretchStarted(Box::new(stretch));
        // The end of the turn has to be its last record.
        session.add(&[Entry { at, record }])?;
        session.add(ending.end.as_slice())?;
        let chosen = model.clone().map(Record::ModelChosen);
        session.add(chosen.map(|record| Entry { at, record }).as_slice())?;

        let source = Source {
            from: crate::COPILOT.into(),
            name: self.listed.name.clone(),
            client: self.listed.client,
            title: self.listed.title.clone(),
            is_archived: self.listed.is_archived,
            project: self.listed.project.clone(),
            is_chat: self.listed.is_chat,
            copy: target.copy,
            copy_of: self.listed.copy_of.clone(),
            changed: state.main.changed,
            totals: state.sum_up(),
            stamp: self.listed.stamp,
            version: REVISION,
            is_uncertain: self.listed.is_uncertain,
            has_gone_on: false,
        };
        let mut info = self.info(target);
        let title = words::title(&source.title, state.first_words.as_deref(), target.copy);
        info.title = title.clone();
        if let Some(before) = before {
            if before.info.title != before.title {
                // The user has changed it in Kedge.
                info.title = before.info.title;
            }
            info.extra = before.info.extra;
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
            title,
            model,
            state: json!(converter.state),
            files: writer.files,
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
        let files = copilot::files_next_to(&self.listed.place);
        if !files.is_empty() {
            adoption = adoption.with_files(&self.listed.place.to_string_lossy(), &files);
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

fn unchanged(info: &SessionInfo) -> Imported {
    let source = Source::of(info);
    Imported {
        session: info.id,
        what: What::Unchanged,
        totals: source.map(|source| source.totals).unwrap_or_default(),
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

/// `None` if there's nothing in it that could be kept.
fn read_branch(import: &Import, id: SessionId, is_cut: bool) -> Result<Option<Old>, StoreError> {
    let Some(branch) = import.branch(id)? else {
        return Ok(None);
    };
    let Some(saved) = SavedBranch::of(&branch)? else {
        return Ok(None);
    };
    // An attempt that broke off may have written this one already.
    let check = Check::new(saved.version, is_cut);
    Old::of(&branch, saved.tail, check).map(Some)
}

/// `None` if the file of a sub-agent is damaged. That must not keep the whole session away.
fn if_readable<T>(result: Result<T, StoreError>) -> Result<Option<T>, StoreError> {
    match result {
        Err(StoreError::Damaged(problem)) => {
            tracing::warn!(problem, "couldn't keep what a sub-agent has done");
            Ok(None)
        }
        result => result.map(Some),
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
    output: &mut impl Output,
    pace: &mut Pace<'_>,
) -> Result<(), ImportError> {
    loop {
        pace.keep(lines)?;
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

/// Only finds out whether there's anything at all.
struct News(bool);

impl Output for News {
    fn add(&mut self, _: Option<&About>, _: Entry) -> Result<(), ImportError> {
        self.0 = true;
        Err(ImportError::Stopped)
    }

    fn save_image(&mut self, _: &[u8]) -> Result<BlobId, ImportError> {
        Ok(BlobId(String::new()))
    }

    fn has_image(&self, _: &BlobId, _: Option<u64>) -> bool {
        true
    }

    fn size_of_image(&self, _: &BlobId) -> Option<(u32, u32)> {
        None
    }

    fn copy_image(&mut self, _: &ImageFile<'_>) -> Result<Option<Copied>, ImportError> {
        Ok(None)
    }
}

/// Writes the session and the conversations with its sub-agents.
struct Writer<'a> {
    store: &'a Store,
    import: &'a Import,
    main: Conversation<'a>,
    branches: BTreeMap<SessionId, Conversation<'a>>,
    files: Files,
}

struct Conversation<'a> {
    recording: Recording<'a>,
    /// What's still to be written.
    entries: Vec<Entry>,
    /// A session can have hundreds of sub-agents. So their files are only open while something is
    /// written to them.
    is_branch: bool,
}

impl<'a> Conversation<'a> {
    fn new(recording: Recording<'a>, is_branch: bool) -> Self {
        Self {
            recording,
            entries: Vec::new(),
            is_branch,
        }
    }

    fn add(&mut self, entry: Entry) -> Result<(), ImportError> {
        self.entries.push(entry);
        let most = if self.is_branch { BATCH / 4 } else { BATCH };
        if self.entries.len() >= most {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StoreError> {
        self.recording.resume()?;
        self.recording.add(&self.entries)?;
        self.entries.clear();
        if self.is_branch {
            self.recording.pause()?;
        }
        Ok(())
    }
}

impl<'a> Writer<'a> {
    fn new(store: &'a Store, import: &'a Import, session: Recording<'a>, files: Files) -> Self {
        Self {
            store,
            import,
            main: Conversation::new(session, false),
            branches: BTreeMap::new(),
            files,
        }
    }

    /// Opens or creates the file for a sub-agent.
    fn branch(&mut self, about: &About) -> Result<&mut Conversation<'a>, ImportError> {
        let slot = match self.branches.entry(about.id) {
            Slot::Occupied(slot) => return Ok(slot.into_mut()),
            Slot::Vacant(slot) => slot,
        };
        let session = &self.main.recording;
        let is_known =
            session.info()?.is_some() && session.branches()?.iter().any(|it| it.id == about.id);
        // If the session doesn't know it, whatever is there is left over from something else.
        let recording = if is_known {
            let missing = || StoreError::Damaged("what a sub-agent has done isn't there".into());
            let mut recording = self.import.branch(about.id)?.ok_or_else(missing)?;
            let saved = SavedBranch::of(&recording)?.ok_or_else(missing)?;
            recording.take_back(saved.tail)?;
            recording
        } else {
            let mut recording = self.import.new_branch(about.id)?;
            recording.pause()?;
            recording
        };
        Ok(slot.insert(Conversation::new(recording, true)))
    }
}

impl Output for Writer<'_> {
    fn add(&mut self, agent: Option<&About>, entry: Entry) -> Result<(), ImportError> {
        match agent {
            Some(about) => self.branch(about)?.add(entry),
            None => self.main.add(entry),
        }
    }

    fn save_image(&mut self, content: &[u8]) -> Result<BlobId, ImportError> {
        self.store.blobs().write(content).map_err(ImportError::Save)
    }

    fn has_image(&self, id: &BlobId, size: Option<u64>) -> bool {
        let has_size = size.is_some_and(|size| self.store.has_blob(id, size));
        has_size || self.store.blobs().read(id).is_ok()
    }

    fn size_of_image(&self, id: &BlobId) -> Option<(u32, u32)> {
        pictures::size(&self.store.blobs().read(id).ok()?)
    }

    fn copy_image(&mut self, file: &ImageFile<'_>) -> Result<Option<Copied>, ImportError> {
        let is_there = |copied: &Copied| self.store.blobs().read(&copied.blob).is_ok();
        match self.files.get(&file.key) {
            Some(None) => return Ok(None),
            Some(Some(copied)) if is_there(copied) => return Ok(Some(copied.clone())),
            _ => {}
        }
        let copied = match file.find() {
            Some((copied, content)) => {
                self.save_image(&content)?;
                Some(copied)
            }
            None => None,
        };
        self.files.insert(file.key.clone(), copied.clone());
        Ok(copied)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests in `tests/import/versions` have no files that are on every computer. If this can't
    /// be read, nobody can add to a session any more.
    #[test]
    fn copied_files_are_remembered() {
        let saved = include_str!("../tests/import/versions/2026-12-29.json");
        let mut saved: Value = serde_json::from_str(saved).unwrap();
        saved["files"]["an event 0"] =
            json!({ "blob": "ab12", "media_type": "image/png", "size": [3, 2] });
        let files = Saved::deserialize(saved).unwrap().files();
        let expected = Copied {
            blob: BlobId("ab12".into()),
            media_type: "image/png".into(),
            size: Some((3, 2)),
        };
        assert_eq!(files["an event 0"], Some(expected));
    }
}
