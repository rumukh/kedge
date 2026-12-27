//! Shows the end of a session that isn't imported yet.
//!
//! A log can have more than a gigabyte, most of it images. Reading all of that takes too long for
//! someone who only wants to see how things stand. So this starts at the end and reads backwards
//! until there's enough to show, or until the time is up.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use kedge_core::{
    agent::{CallState, Entry, Item, Record, Turn},
    blob::BlobId,
    message::{Author, Part, UserMessage},
};
use kedge_store::Store;
use memchr::memmem;

use crate::{
    ImportError,
    convert::{self, About, Converter, Output, State, starts_turn},
    event::{AssistantMessage, BinaryAsset, Event, mend},
    import::Task,
    journal::{Journal, JournalError, Tail},
    names::blob_id,
    priority::Hurry,
    words,
};

/// Enough to fill a screen, mostly.
const TURNS: usize = 3;
/// If there's that much, one turn has to do.
const PLENTY: usize = 16 * 1024 * 1024;

/// How much is read at first. After that it's twice as much each time.
const FIRST: usize = 1024 * 1024;
/// More than that is never in memory. If a turn is even longer, its end has to do.
const MOST: usize = 64 * 1024 * 1024;

/// After this long, what's there has to do. Everything together has to stay below a second, even
/// if the computer is busy with something else.
const READING: Duration = Duration::from_millis(300);
/// The same for the images, from the start of it all. The import gets those that are missing.
const IMAGES: Duration = Duration::from_millis(600);
/// How many images are saved at once. Mostly that's waiting for the disk.
const SAVERS: usize = 4;

/// Longer outputs are cut, in bytes, because all of this is shown at once.
const LONGEST_OUTPUT: usize = 4_000;

/// The end of a session that isn't imported yet.
#[derive(Clone, Debug, Default)]
pub struct Recent {
    /// The newest turns, the oldest first. They get the same IDs when the session is imported.
    ///
    /// If the newest turn is very long, only its end is here. Then its ID is another one, and a
    /// message from Kedge stands in for the prompt.
    pub turns: Vec<Turn>,
    /// Whether there's more before that.
    pub has_older: bool,
}

pub(crate) fn recent(task: &Task<'_>) -> Result<Recent, ImportError> {
    const ATTEMPTS: usize = 3;
    // Someone is waiting for this.
    let _hurry = Hurry::new();
    let start = Instant::now();
    for _ in 0..ATTEMPTS {
        let journal = Journal::find(&task.listed.place)?;
        match read_tail(&journal, start) {
            Ok((tail, starts)) => {
                let (recent, images, inline) = show(task, &tail, &starts);
                save_images(task.store, (tail, inline), images, start);
                return Ok(recent);
            }
            Err(JournalError::Changed) => {}
            Err(JournalError::Disk(error)) => return Err(error.into()),
        }
    }
    Err(ImportError::Changing)
}

/// The end of the log, and the places in it where turns start, the newest first. If there are
/// more than [`TURNS`], only the next one is there, too.
fn read_tail(journal: &Journal, start: Instant) -> Result<(Tail, Vec<usize>), JournalError> {
    let mut tail = Tail::new(journal)?;
    let mut size = FIRST;
    loop {
        tail.read_more(size)?;
        let starts: Vec<usize> = tail
            .lines()
            .filter(|(_, line)| is_start(line))
            .map(|(place, _)| place)
            .take(TURNS + 1)
            .collect();
        let is_plenty = tail.size() >= PLENTY && !starts.is_empty();
        let is_enough = starts.len() >= TURNS || is_plenty || tail.is_all();
        // On a slow disk, the next piece must not take too long either.
        let time = start.elapsed();
        let per_second = tail.size() as f64 / time.as_secs_f64();
        let possible = per_second * READING.saturating_sub(time).as_secs_f64();
        let room = MOST.saturating_sub(tail.size());
        size = (size * 2).min(possible as usize).min(room);
        if is_enough || size < FIRST {
            return Ok((tail, starts));
        }
    }
}

fn is_start(line: &[u8]) -> bool {
    // Reading every line would take much longer, and nearly all of them start like this.
    let start = &line[..line.len().min(80)];
    let is_other = start.starts_with(b"{\"type\":\"") && !start.starts_with(b"{\"type\":\"user.");
    !is_other && Event::read(&mend(line)).is_ok_and(|event| starts_turn(&event))
}

/// Images that aren't assets, but part of an event.
type Inline = HashMap<BlobId, Vec<u8>>;

/// Also returns the images that are needed, the newest first.
fn show(task: &Task<'_>, tail: &Tail, starts: &[usize]) -> (Recent, Vec<BlobId>, Inline) {
    let shown = &starts[..starts.len().min(TURNS)];
    let place = shown.last().copied().unwrap_or(0);
    let lines = || tail.lines_from(place).filter(|line| !is_asset(line));
    let folder = task.listed.folder.to_string_lossy();
    let mut converter = Converter::new(State::default(), &task.listed.name, &folder, task.models);

    let events = lines().filter_map(|line| Event::read(line).ok());
    let mut replies = events.filter(|it| it.kind == "assistant.message" && it.agent.is_none());
    let model = replies.find_map(|reply| reply.data::<AssistantMessage>().model);
    let mut entries = Entries::default();
    let middle = lines().find_map(|line| Event::read(line).ok());
    let middle = middle.filter(|_| starts.is_empty() && !tail.is_all());
    for line in tail.lines_before(place).filter(|line| chooses_model(line)) {
        let _ = converter.read(line, true, &mut entries);
    }
    let turn = middle.map(|event| {
        let turn = convert::Turn::new(converter.id_in_the_middle(&event), event.at);
        entries
            .entries
            .push(beginning_missing(&turn, model.clone()));
        turn
    });
    converter.start_in_the_middle(model, turn);
    for line in lines() {
        // Whatever goes wrong here goes wrong in the import, too, and that one tells.
        let _ = converter.read(line, true, &mut entries);
    }
    let ending = converter.ending(None);
    entries.entries.extend(ending.calls);
    entries.entries.extend(ending.end);

    let inline = std::mem::take(&mut entries.inline);
    let mut turns = entries.into_turns();
    let mut images = Vec::new();
    for turn in turns.iter_mut().rev() {
        for item in turn.items.iter_mut().rev() {
            if let Item::Call(call) = item
                && let CallState::Ended(result) = &mut call.state
            {
                result.parts.iter_mut().for_each(shorten);
                images.extend(result.parts.iter().filter_map(blob));
            }
        }
        images.extend(turn.head.message.parts.iter().filter_map(blob));
    }
    let recent = Recent {
        turns,
        has_older: starts.len() > TURNS || !tail.is_all(),
    };
    (recent, images, inline)
}

fn beginning_missing(turn: &convert::Turn, model: Option<String>) -> Entry {
    Entry {
        at: turn.started,
        record: Record::TurnStarted {
            turn: turn.id,
            message: UserMessage {
                author: Author::Kedge,
                parts: vec![Part::Text(words::BEGINNING_MISSING.into())],
            },
            model: model.unwrap_or_default(),
            effort: None,
            extra: serde_json::Value::Null,
        },
    }
}

fn chooses_model(line: &[u8]) -> bool {
    let kinds = ["session.start", "session.resume", "session.model_change"];
    let line = line.strip_prefix(b"{\"type\":\"");
    line.is_some_and(|line| kinds.iter().any(|kind| line.starts_with(kind.as_bytes())))
}

fn is_asset(line: &[u8]) -> bool {
    line.starts_with(b"{\"type\":\"session.binary_asset\"")
}

fn blob(part: &Part) -> Option<BlobId> {
    match part {
        Part::Image { blob, .. } => Some(blob.clone()),
        Part::Text(_) => None,
    }
}

fn shorten(part: &mut Part) {
    if let Part::Text(text) = part
        && text.len() > LONGEST_OUTPUT
    {
        let end = text.floor_char_boundary(LONGEST_OUTPUT);
        *text = format!("{}{}", &text[..end], words::rest_missing(text.len() - end));
    }
}

/// Saves as many as possible in time. Syncing a file can take long, so nobody waits for a thread
/// that isn't done by then.
fn save_images(store: &Store, content: (Tail, Inline), mut images: Vec<BlobId>, start: Instant) {
    let mut known = HashSet::new();
    images.retain(|blob| known.insert(blob.clone()));
    let savers = images.len().min(SAVERS);
    let left = Arc::new((content, Mutex::new(images.into_iter())));
    let (done, all_done) = mpsc::channel::<()>();
    for _ in 0..savers {
        let (store, left, done) = (store.clone(), left.clone(), done.clone());
        let work = move || {
            let (content, images) = &*left;
            let next = || images.lock().unwrap_or_else(PoisonError::into_inner).next();
            while let Some(blob) = next().filter(|_| start.elapsed() < IMAGES) {
                save_image(&store, content, &blob);
            }
            drop(done);
        };
        if let Err(error) = thread::Builder::new().spawn(work) {
            tracing::warn!(%error, "couldn't start to save images");
        }
    }
    drop(done);
    // Nobody ever sends anything. It fails as soon as no thread is left that could.
    let _ = all_done.recv_timeout(IMAGES.saturating_sub(start.elapsed()));
}

fn save_image(store: &Store, (tail, inline): &(Tail, Inline), blob: &BlobId) {
    if store.blobs().read(blob).is_ok() {
        return;
    }
    // The name of the image is at the start of the line.
    let is_it = |line: &&[u8]| {
        let start = &line[..line.len().min(400)];
        is_asset(line) && memmem::find(start, blob.0.as_bytes()).is_some()
    };
    let asset = || {
        let line = tail.lines_from(0).find(is_it)?;
        let asset: BinaryAsset<'_> = Event::read(line).ok()?.data();
        BASE64_STANDARD.decode(asset.data.as_bytes()).ok()
    };
    // If it isn't there, it's further up in the log.
    if let Some(content) = inline.get(blob).cloned().or_else(asset)
        && let Err(error) = store.blobs().write(&content)
    {
        tracing::warn!(%error, "couldn't save an image");
    }
}

/// What the main conversation gets.
#[derive(Default)]
struct Entries {
    entries: Vec<Entry>,
    inline: Inline,
}

impl Entries {
    fn into_turns(self) -> Vec<Turn> {
        let mut turns: Vec<Vec<Entry>> = Vec::new();
        for entry in self.entries {
            if matches!(entry.record, Record::TurnStarted { .. }) {
                turns.push(Vec::new());
            }
            // What comes before the first turn is only the choice of the model.
            if let Some(turn) = turns.last_mut() {
                turn.push(entry);
            }
        }
        let turns = turns.into_iter().filter_map(|entries| {
            let id = match entries.first()?.record {
                Record::TurnStarted { turn, .. } => turn,
                _ => return None,
            };
            Turn::from_entries(id, entries)
        });
        turns.collect()
    }
}

impl Output for Entries {
    fn add(&mut self, agent: Option<&About>, entry: Entry) -> Result<(), ImportError> {
        if agent.is_none() {
            self.entries.push(entry);
        }
        Ok(())
    }

    fn save_image(&mut self, content: &[u8]) -> Result<BlobId, ImportError> {
        let id = blob_id(content);
        self.inline.insert(id.clone(), content.to_owned());
        Ok(id)
    }

    fn has_image(&self, _: &BlobId, _: Option<u64>) -> bool {
        // If it isn't here yet, the import gets it.
        true
    }
}
