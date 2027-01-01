//! Finds what was said in all conversations.
//!
//! The store has a [copy](sepulkit_store::said) of that, and a thread keeps it up to date. It reads the files
//! of the sessions, and Copilot's own logs of those that nobody has gone on with here. So it doesn't matter
//! whether they're imported, or whether Copilot is still at work in them. Each look only reads what's new.
//!
//! Every search begins with a look. So there's hardly anything to do in between, and that's only for the next
//! search to have less to wait for. Nobody should notice it: the thread rests as long as it works, and while
//! the user is at work, it does nothing. Only if somebody is searching, it doesn't wait for anything.
//!
//! The search itself goes through all texts from start to end. They fit into memory, and that's quicker than
//! any index for what people type: parts of words, and the first letters of one.

mod hear;
mod memory;
mod user;

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ops::{ControlFlow, RangeInclusive},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use sepulkit_core::{
    agent::{Record, Status},
    id::SessionId,
    time::Timestamp,
};
use sepulkit_import::{ImportError, LogPlace, Source};
use sepulkit_link::extension::{
    FindText, FoundPlace, FoundPrompt, FoundPrompts, FoundSession, FoundText, SaidBy,
};
use sepulkit_store::{
    Listed, Origin, Reader, StoreError,
    said::{News, SaidText, Speaker},
};
use sepulkit_text::find::{Excerpt, Words, excerpt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{sleep, timeout},
};

use self::{
    hear::{Ear, Ears},
    memory::Memory,
    user::is_at_work,
};
use crate::{
    connection::no_channel,
    host::Host,
    names::{self, Channel},
    rpc::Fault,
    session::summary::{Marks, has_gone_on},
};

/// Right after the start, everything else needs the disk.
const FIRST_LOOK: Duration = Duration::from_secs(120);
const LOOK_EVERY: Duration = Duration::from_secs(300);

/// While somebody types, each letter is a question. What a look has found this long ago is still good.
const FRESH: Duration = Duration::from_secs(3);

/// How long an answer waits for the look. If somebody asks the same again, they know what there was before
/// it.
const PATIENCE: Duration = Duration::from_millis(150);
const PATIENCE_AGAIN: Duration = Duration::from_secs(1);

/// If nobody has asked for this long, nobody waits any more.
const LONGEST_INTEREST: Duration = Duration::from_secs(10);

/// The texts are in memory for so long after the last question.
const LONGEST_MEMORY: Duration = Duration::from_secs(120);

/// Unless somebody waits, this works for so long and then rests for as long. That's the same as for imports.
const WORK: Duration = Duration::from_millis(10);
const LONGEST_REST: Duration = Duration::from_millis(100);

/// How many records are read at once.
const BATCH: usize = 100;

/// So many bytes are enough for one answer, and so many more go with each text.
const ENOUGH: usize = 1 << 20;
const OVERHEAD: usize = 200;

/// No list on a screen is longer.
const MOST_SESSIONS: usize = 200;
const MOST_PLACES: usize = 200;

/// In characters. That's about two lines of a narrow list.
const LENGTH: usize = 200;

/// Counts the changes to what counts as said. After one, everything is read once more.
const VERSION: u32 = 1;

pub struct Said {
    wish: Mutex<Wish>,
    /// The thread may be waiting for a change of `wish`.
    changed: Condvar,
    progress: watch::Sender<Progress>,
    /// Somebody waits for what the thread is reading.
    is_urgent: AtomicBool,
    /// The same as in the file. Whoever changes that one holds this. `None` if nobody is searching.
    memory: Mutex<Option<Memory>>,
    /// The sessions that clients know by another name than their ID.
    names: Mutex<HashMap<SessionId, String>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Wish {
    /// How many looks somebody has wanted, how many have begun, and when the last one has.
    wanted: u64,
    begun: u64,
    begun_at: Option<Instant>,
    /// When somebody has last asked something.
    asked_at: Option<Instant>,
    is_over: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    /// How many looks are done.
    done: u64,
    /// Whether the last one has come to its end.
    is_whole: bool,
    /// How many sessions are left in the one that's going on.
    left: usize,
}

/// Whether the same client has asked something before this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Before {
    Nothing,
    /// So it may just be typing.
    Something,
    /// So it wants more than there was the last time.
    TheSame,
}

/// A session, and what has to be different if there's something new in it.
struct There {
    session: SessionId,
    changed: Timestamp,
    /// It's in Copilot, and nobody has gone on with it here.
    is_log: bool,
    /// The list is a little late while an agent works.
    is_busy: bool,
    /// `None` if nobody can read it.
    mark: Option<String>,
}

/// Up to where a session was read, in [`News::state`].
#[derive(Serialize, Deserialize)]
struct State {
    version: u32,
    place: Place,
    ears: Ears,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Place {
    /// The number of the last record in the session's file.
    Own(i64),
    Log(Box<LogPlace>),
}

impl State {
    /// `None` if it's from a version that has read it in another way.
    fn read(state: &str) -> Option<Self> {
        let state: Self = serde_json::from_str(state).ok()?;
        (state.version == VERSION).then_some(state)
    }
}

/// What's new in a session.
struct Read {
    /// It's everything from the start.
    is_all: bool,
    place: Place,
    ears: Ears,
}

impl Read {
    fn into_news(mut self, mark: &str) -> News {
        let texts = self.ears.take();
        let state = State {
            version: VERSION,
            place: self.place,
            ears: self.ears,
        };
        News {
            is_all: self.is_all,
            texts,
            mark: mark.to_owned(),
            state: json!(state).to_string(),
        }
    }
}

enum Trouble {
    /// The host is about to end.
    Stopped,
    Problem(String),
}

impl From<StoreError> for Trouble {
    fn from(error: StoreError) -> Self {
        Self::Problem(error.to_string())
    }
}

impl From<ImportError> for Trouble {
    fn from(error: ImportError) -> Self {
        match error {
            ImportError::Stopped => Self::Stopped,
            error => Self::Problem(error.to_string()),
        }
    }
}

impl Default for Said {
    fn default() -> Self {
        Self {
            wish: Mutex::default(),
            changed: Condvar::new(),
            progress: watch::Sender::new(Progress::default()),
            is_urgent: AtomicBool::new(false),
            memory: Mutex::default(),
            names: Mutex::default(),
            thread: Mutex::default(),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // None of them is ever left half changed.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The questions.
impl Said {
    /// Answers [`FIND_TEXT`](sepulkit_link::extension::FIND_TEXT).
    pub async fn find(
        &self,
        host: &Arc<Host>,
        question: FindText,
        before: Before,
    ) -> Result<FoundText, Fault> {
        let only = match Channel::parse(&question.channel) {
            Some(Channel::Host) => None,
            Some(Channel::Session(name)) => Some(names::session_id(name)),
            _ => return Err(no_channel()),
        };
        let Some(words) = Words::new(&question.text) else {
            return Ok(FoundText {
                is_complete: true,
                ..FoundText::default()
            });
        };
        // For sessions that are new in Copilot.
        host.imports.look_again();
        let look = self.want_look(before);
        let patience = match before {
            Before::TheSame => PATIENCE_AGAIN,
            Before::Nothing | Before::Something => PATIENCE,
        };
        let mut progress = self.progress.subscribe();
        let is_done = |progress: &Progress| progress.done >= look;
        let _ = timeout(patience, progress.wait_for(is_done)).await;
        // In this order. So what was read by now is there, whatever else comes.
        let progress = *self.progress.borrow();
        self.forget_later(host);
        let host = host.clone();
        let answer = spawn_blocking(move || {
            let found = host.said.answer(&host, &words, only, &question);
            if let Err(StoreError::Damaged(_)) = &found {
                // The file is gone, and the next look writes all of it again.
                *lock(&host.said.memory) = None;
                lock(&host.said.wish).begun_at = None;
                return Ok(FoundText::default());
            }
            let found = found?;
            Ok(FoundText {
                is_complete: progress.done >= look && progress.is_whole,
                left: number(progress.left),
                ..found
            })
        });
        answer
            .await
            .unwrap_or_else(|_| Err(Fault::internal("The search has crashed.")))
    }

    /// Returns the number of the look that's good enough for this question.
    fn want_look(&self, before: Before) -> u64 {
        let mut wish = lock(&self.wish);
        wish.asked_at = Some(Instant::now());
        self.is_urgent.store(true, Ordering::Relaxed);
        let is_fresh = |begun: Instant| begun.elapsed() < FRESH;
        if before != Before::Nothing && wish.begun_at.is_some_and(is_fresh) {
            return wish.begun;
        }
        wish.wanted = wish.begun + 1;
        self.changed.notify_all();
        wish.wanted
    }

    fn forget_later(&self, host: &Arc<Host>) {
        let host = host.clone();
        tokio::spawn(async move {
            sleep(LONGEST_MEMORY).await;
            let said = &host.said;
            let asked_at = lock(&said.wish).asked_at;
            if asked_at.is_none_or(|asked| asked.elapsed() >= LONGEST_MEMORY) {
                *lock(&said.memory) = None;
            }
        });
    }

    /// Blocks. The first question after a while takes longer, because all texts have to be read.
    fn answer(
        &self,
        host: &Host,
        words: &Words,
        only: Option<SessionId>,
        question: &FindText,
    ) -> Result<FoundText, StoreError> {
        let file = host.store.said();
        let most = |wanted: u32, most| usize::try_from(wanted).unwrap_or(most).min(most);
        // Until the end, so that the numbers still stand for the same texts.
        let mut memory = lock(&self.memory);
        let memory = match &mut *memory {
            Some(memory) => memory,
            none => none.insert(Memory::load(file)?),
        };
        let places = most(question.places, MOST_PLACES);
        let (hits, more) = memory.find(words, only, most(question.most, MOST_SESSIONS), places);
        let mut sessions = Vec::with_capacity(hits.len());
        for hit in hits {
            let name = lock(&self.names).get(&hit.session).cloned();
            let name = name.unwrap_or_else(|| hit.session.to_string());
            let mut places = Vec::with_capacity(hit.places.len());
            for number in hit.places {
                let text = file.text(hit.session, number)?;
                let place = text.map(|text| show(&name, text, words));
                // If the file was damaged, there may already be a new one. In there, the numbers stand for
                // other texts.
                places.extend(place.filter(|place| !place.hits.is_empty()));
            }
            sessions.push(FoundSession {
                session: names::session_uri(&name),
                places,
                count: number(hit.count),
            });
        }
        Ok(FoundText {
            sessions,
            more: number(more),
            ..FoundText::default()
        })
    }

    /// The session was deleted, and so was everything in the file.
    pub fn forget(&self, session: SessionId) {
        if let Some(memory) = &mut *lock(&self.memory) {
            memory.forget(session);
        }
    }
}

fn number(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn by(who: Speaker) -> SaidBy {
    match who {
        Speaker::User => SaidBy::User,
        Speaker::Other => SaidBy::Other,
        Speaker::Agent => SaidBy::Agent,
    }
}

/// `name` is the one of the session.
fn show(name: &str, said: SaidText, words: &Words) -> FoundPlace {
    let Excerpt { text, hits } = excerpt(&said.text, words, LENGTH);
    FoundPlace {
        chat: match said.branch {
            Some(branch) => names::branch_uri(name, branch),
            None => names::chat_uri(name),
        },
        turn: said.turn,
        part: said.part,
        at: names::time(said.at),
        by: by(said.who),
        text,
        hits: hits
            .into_iter()
            .map(|hit| (number(hit.start), number(hit.end)))
            .collect(),
    }
}

/// The thread.
impl Said {
    pub fn start(&self, host: &Arc<Host>) {
        let work = {
            let host = host.clone();
            move || host.said.run(&host)
        };
        match thread::Builder::new().name("said".into()).spawn(work) {
            Ok(thread) => *lock(&self.thread) = Some(thread),
            Err(error) => tracing::error!(%error, "nobody can search in what was said"),
        }
    }

    /// Blocks for a moment.
    pub fn stop(&self) {
        lock(&self.wish).is_over = true;
        self.changed.notify_all();
        if let Some(thread) = lock(&self.thread).take() {
            let _ = thread.join();
        }
    }

    fn run(&self, host: &Host) {
        // What couldn't be read, and how it was then. It's only worth another try once it's different.
        let mut failed = HashMap::new();
        let mut pause = FIRST_LOOK;
        while let Some(look) = self.next_look(pause) {
            pause = LOOK_EVERY;
            let start = Instant::now();
            let is_whole = match self.look(host, &mut failed) {
                Ok(0) => true,
                Ok(read) => {
                    tracing::debug!(sessions = read, time = ?start.elapsed(), "has read what was said");
                    true
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't keep what was said");
                    // Maybe nothing of it is there any more.
                    *lock(&self.memory) = None;
                    false
                }
            };
            self.progress.send_replace(Progress {
                done: look,
                is_whole,
                left: 0,
            });
        }
    }

    /// Waits until somebody wants a look, or until it's time for one. `None` if it's over.
    fn next_look(&self, pause: Duration) -> Option<u64> {
        let is_nothing = |wish: &mut Wish| !wish.is_over && wish.wanted <= wish.begun;
        let waited = self
            .changed
            .wait_timeout_while(lock(&self.wish), pause, is_nothing);
        let (mut wish, _) = waited.unwrap_or_else(PoisonError::into_inner);
        if wish.is_over {
            return None;
        }
        wish.begun += 1;
        wish.begun_at = Some(Instant::now());
        Some(wish.begun)
    }

    /// Lets others go first, unless somebody is waiting for this. Has to be called often.
    fn make_way(&self) -> ControlFlow<()> {
        const MOMENT: Duration = Duration::from_secs(1);
        let mut wish = lock(&self.wish);
        loop {
            if wish.is_over {
                return ControlFlow::Break(());
            }
            let asked_at = wish.asked_at;
            let is_urgent = asked_at.is_some_and(|asked| asked.elapsed() < LONGEST_INTEREST);
            self.is_urgent.store(is_urgent, Ordering::Relaxed);
            if is_urgent || !is_at_work() {
                return ControlFlow::Continue(());
            }
            let waited = self.changed.wait_timeout(wish, MOMENT);
            wish = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// The same for whoever doesn't look after that by themselves. `since` is when they've begun to work.
    fn rest(&self, since: &mut Instant) -> Result<(), Trouble> {
        let worked = since.elapsed();
        if worked < WORK {
            return Ok(());
        }
        if !self.is_urgent.load(Ordering::Relaxed) {
            thread::sleep(worked.min(LONGEST_REST));
        }
        let goes_on = self.make_way().is_continue();
        *since = Instant::now();
        goes_on.then_some(()).ok_or(Trouble::Stopped)
    }

    /// Reads what's new everywhere. Returns in how many sessions that was. It only fails if that can't be kept.
    fn look(
        &self,
        host: &Host,
        failed: &mut HashMap<SessionId, Option<String>>,
    ) -> Result<usize, StoreError> {
        let file = host.store.said();
        let (all, is_whole) = self.sessions(host)?;
        let marks = file.marks()?;
        if is_whole {
            let all: HashSet<_> = all.iter().map(|it| it.session).collect();
            for gone in marks.keys().filter(|session| !all.contains(session)) {
                // Usually that has happened already when the session was deleted.
                file.forget(*gone)?;
                self.forget(*gone);
            }
        }
        let has_news = |it: &There| {
            let is_other = it.mark.is_some() && marks.get(&it.session) != it.mark.as_ref();
            (is_other || it.is_busy) && failed.get(&it.session) != Some(&it.mark)
        };
        let news: Vec<There> = all.into_iter().filter(has_news).collect();
        let count = news.len();
        for (number, it) in news.into_iter().enumerate() {
            let left = count - number;
            self.progress.send_modify(|progress| progress.left = left);
            if self.make_way().is_break() {
                return Ok(number);
            }
            let before = file.state(it.session)?;
            let state = before.as_deref().and_then(State::read);
            // A mistake of ours in one session shouldn't keep people from finding all others.
            let read = catch_unwind(AssertUnwindSafe(|| match it.is_log {
                true => self.read_log(host, it.session, state),
                false => self.read_own(host, it.session, state),
            }));
            let crashed = |_| Err(Trouble::Problem("it has crashed".into()));
            match read.unwrap_or_else(crashed) {
                Ok(read) => {
                    let news = read.into_news(it.mark.as_deref().unwrap_or_default());
                    let is_same = marks.get(&it.session) == it.mark.as_ref()
                        && before.as_ref() == Some(&news.state);
                    if !is_same {
                        self.keep(host, &it, &news)?;
                    }
                }
                Err(Trouble::Stopped) => return Ok(number),
                Err(Trouble::Problem(problem)) => {
                    let session = it.session;
                    tracing::warn!(%session, problem, "couldn't read what was said in a session");
                    failed.insert(session, it.mark);
                }
            }
        }
        Ok(count)
    }

    /// Everything that's in the list of sessions, the newest first, and whether that's all of it. Right after the
    /// start, nobody knows yet what Copilot has.
    fn sessions(&self, host: &Host) -> Result<(Vec<There>, bool), StoreError> {
        host.imports.wait_for_look();
        // In this order. A session that's imported in between is in the store's list then.
        let logs = host.imports.logs();
        let is_whole = logs.is_some();
        let mut logs = logs.unwrap_or_default();
        let mut all = Vec::new();
        let mut names = HashMap::new();
        for Listed { info, damaged } in host.store.list()? {
            let session = info.id;
            names.extend(Marks::of(&info).name.map(|name| (session, name)));
            let source = Source::of(&info);
            let is_theirs = source.is_some_and(|source| !has_gone_on(&info, &source));
            if is_theirs && (logs.contains_key(&session) || !is_whole) {
                continue;
            }
            // There may be more in Copilot, but nobody can see that here before there's another copy.
            logs.remove(&session);
            let changed = info.changed;
            all.push(There {
                session,
                changed,
                is_log: false,
                is_busy: info.status == Status::Working,
                mark: damaged.is_none().then(|| mark("own", changed)),
            });
        }
        for (session, changed) in logs {
            all.push(There {
                session,
                changed,
                is_log: true,
                is_busy: false,
                // If it has just gone, the next look finds that out.
                mark: host.imports.stamp(session).map(|stamp| mark("log", stamp)),
            });
        }
        all.sort_by_key(|it| Reverse((it.changed, it.session)));
        *lock(&self.names) = names;
        Ok((all, is_whole))
    }

    fn read_log(
        &self,
        host: &Host,
        session: SessionId,
        state: Option<State>,
    ) -> Result<Read, Trouble> {
        const ATTEMPTS: usize = 3;
        let (place, ears) = match state {
            Some(State {
                place: Place::Log(place),
                ears,
                ..
            }) => (Some(*place), ears),
            _ => (None, Ears::default()),
        };
        for _ in 0..ATTEMPTS {
            let mut log = host.imports.log(session, place.clone())?;
            let is_all = log.is_from_start();
            let mut ears = match is_all {
                true => Ears::default(),
                false => ears.clone(),
            };
            let read = log.read(
                &self.is_urgent,
                |_| self.make_way(),
                |branch, entry| ears.of(branch).hear(&entry),
            );
            match read {
                // Copilot has taken back something that was already read. The next attempt finds that out.
                Err(ImportError::Changing) => {}
                read => {
                    read?;
                    return Ok(Read {
                        is_all,
                        place: Place::Log(Box::new(log.place())),
                        ears,
                    });
                }
            }
        }
        Err(ImportError::Changing.into())
    }

    fn read_own(
        &self,
        host: &Host,
        session: SessionId,
        state: Option<State>,
    ) -> Result<Read, Trouble> {
        let (mut last, mut ears, is_all) = match state {
            Some(State {
                place: Place::Own(last),
                ears,
                ..
            }) => (last, ears, false),
            _ => (0, Ears::default(), true),
        };
        let reader = host.store.read(session)?;
        self.hear(&reader, &mut last, &mut ears, None)?;
        for branch in reader.branches()? {
            // Here, nothing is added to these any more. What the user has left behind in Copilot is there
            // twice, up to the place where they went back.
            let is_agents = matches!(branch.origin, Origin::Agent { .. });
            if !is_agents || ears.knows(branch.id) {
                continue;
            }
            match host.store.branch(session, branch.id) {
                Ok(reader) => self.hear(&reader, &mut 0, &mut ears, Some(branch.id))?,
                Err(error) => {
                    tracing::debug!(%session, %error, "couldn't read what a sub-agent has said");
                }
            }
        }
        Ok(Read {
            is_all,
            place: Place::Own(last),
            ears,
        })
    }

    /// Goes through the records after `last`.
    fn hear(
        &self,
        reader: &Reader,
        last: &mut i64,
        ears: &mut Ears,
        branch: Option<SessionId>,
    ) -> Result<(), Trouble> {
        let mut since = Instant::now();
        let ear = ears.of(branch);
        loop {
            let records = reader.said(*last, BATCH)?;
            let Some((newest, _)) = records.last() else {
                break;
            };
            *last = *newest;
            for (_, entry) in &records {
                hear_answers(reader, ear)?;
                ear.hear(entry);
            }
            self.rest(&mut since)?;
        }
        Ok(hear_answers(reader, ear)?)
    }

    fn keep(&self, host: &Host, it: &There, news: &News) -> Result<(), StoreError> {
        // Somebody may be deleting it at this moment.
        let is_there = || match it.is_log {
            true => host.imports.knows(it.session),
            false => host.store.has(it.session),
        };
        let mut memory = lock(&self.memory);
        let numbers = host.store.said().add(it.session, news, is_there)?;
        if let (Some(memory), Some(numbers)) = (&mut *memory, numbers) {
            memory.add(it.session, news, &numbers);
        }
        Ok(())
    }
}

/// These aren't among the records, because nobody wants to read the results of all calls for them.
fn hear_answers(reader: &Reader, ear: &mut Ear) -> Result<(), StoreError> {
    for call in ear.open_questions() {
        if let Some((at, ended)) = reader.end_of_call(call)? {
            ear.hear_end(at, &ended);
        }
    }
    Ok(())
}

/// Everything that somebody has told the agent, word for word. That's about the turns whose first records have
/// these numbers.
///
/// The copy for the search isn't enough for this. It can be behind, it has prompts as people see them, and only
/// the start of very long ones.
pub fn find_prompts(
    reader: &Reader,
    turns: RangeInclusive<i64>,
) -> Result<FoundPrompts, StoreError> {
    let mut ear = Ear::for_prompts();
    let mut found = FoundPrompts::default();
    let (mut size, mut read) = (0, turns.start() - 1);
    loop {
        let records = reader.said(read, BATCH)?;
        for (number, entry) in &records {
            read = *number;
            hear_answers(reader, &mut ear)?;
            for said in ear.take() {
                size += said.text.len() + OVERHEAD;
                found.prompts.push(prompt(said));
            }
            if let Record::TurnStarted { turn, .. } = &entry.record {
                let is_over = read > *turns.end();
                if is_over || size >= ENOUGH {
                    found.next = (!is_over).then(|| turn.to_string());
                    return Ok(found);
                }
            }
            ear.hear(entry);
        }
        if records.is_empty() {
            hear_answers(reader, &mut ear)?;
            found.prompts.extend(ear.take().into_iter().map(prompt));
            return Ok(found);
        }
    }
}

fn prompt(said: SaidText) -> FoundPrompt {
    FoundPrompt {
        turn: said.turn,
        at: names::time(said.at),
        by: by(said.who),
        call: said.part,
        text: said.text,
    }
}

/// What's in there has to be something else as soon as there's something new.
fn mark(from: &str, now: impl Serialize) -> String {
    json!([VERSION, from, now]).to_string()
}
