//! Shows the end of a session that isn't imported yet.
//!
//! A log can have more than a gigabyte, most of it images. Reading all of that takes too long for
//! someone who only wants to see how things stand. So this starts at the end and reads backwards
//! until there's enough to show, or until the time is up.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use memchr::memmem;
use sepulkit_core::{
    agent::{CallState, Entry, Item, NoteReason, Record, Turn},
    blob::BlobId,
    message::{Author, Part, UserMessage},
    time::Timestamp,
};
use sepulkit_store::Store;
use sepulkit_tools::pictures;

use crate::{
    ImportError,
    choice::{self, Choice},
    convert::{self, About, Converter, Copied, ImageFile, Output, State, starts_turn},
    event::{AssistantMessage, BinaryAsset, Event, mend},
    import::Task,
    journal::{Journal, JournalError, Place, Tail},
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

/// Everything together has to stay below a second, even if the computer is busy with something else.
const LIMITS: Limits = Limits {
    most: 64 * 1024 * 1024,
    reading: Duration::from_millis(300),
    looking: Duration::from_millis(600),
    choosing: Duration::from_millis(100),
};

#[derive(Clone, Copy)]
struct Limits {
    /// More than that is never in memory. If a turn is even longer, its end has to do.
    most: usize,
    /// After this long, what's there has to do.
    reading: Duration,
    /// The same for finding out where a very long turn starts, from the start of it all.
    looking: Duration,
    /// How long it may take to find out how hard the model was told to think. Hardly anybody looks
    /// at that.
    choosing: Duration,
}

/// How many images are saved at once. Mostly that's waiting for the disk.
const SAVERS: usize = 4;

/// How many bytes are read from other files, if the log knows what was in them. The import gets the
/// rest.
const MOST_FROM_FILES: usize = 32 * 1024 * 1024;

/// The end of a session that isn't imported yet.
#[derive(Clone, Debug, Default)]
pub struct Recent {
    /// The newest turns, the oldest first. When the session is imported, they're just the same.
    ///
    /// Only if the newest turn is very long, its middle is missing, and a note says so. If it's so
    /// long that even its start is out of reach, its ID is another one, and a message from Sepulkit
    /// stands in for the prompt.
    pub turns: Vec<Turn>,
    /// Whether there's more before that.
    pub has_older: bool,
}

pub(crate) fn recent(task: &Task<'_>) -> Result<Recent, ImportError> {
    recent_within(task, LIMITS)
}

fn recent_within(task: &Task<'_>, limits: Limits) -> Result<Recent, ImportError> {
    const ATTEMPTS: usize = 3;
    // Someone is waiting for this.
    let _hurry = Hurry::new();
    let start = Instant::now();
    for _ in 0..ATTEMPTS {
        let journal = Journal::find(&task.listed.place)?;
        match End::read(&journal, start, limits) {
            Ok(end) => {
                let (recent, images, inline) = show(task, &end);
                save_images(task.store, (end.tail, inline), images);
                return Ok(recent);
            }
            Err(JournalError::Changed) => {}
            Err(JournalError::Disk(error)) => return Err(error.into()),
        }
    }
    Err(ImportError::Changing)
}

/// The end of a log.
struct End {
    tail: Tail,
    /// The places in it where turns start, the newest first. If there are more than [`TURNS`],
    /// only the next one is there, too.
    starts: Vec<usize>,
    /// If the newest turn starts before all of that, this is the line.
    beginning: Option<Place>,
    /// The same for the line that has chosen the model.
    choice: Option<Place>,
}

impl End {
    fn read(journal: &Journal, start: Instant, limits: Limits) -> Result<Self, JournalError> {
        let (tail, starts) = read_tail(journal, start, limits)?;
        let mut end = Self {
            tail,
            starts,
            beginning: None,
            choice: None,
        };
        let tail = &end.tail;
        if tail.is_all() {
            return Ok(end);
        }
        let until = start + limits.looking;
        if end.starts.is_empty() {
            end.beginning = tail.find_before(None, &["{\"type\":\"user."], is_start, until)?;
        }
        let is_chosen = tail.lines_before(end.first_shown()).any(chooses_model);
        if !is_chosen {
            let until = until.min(Instant::now() + limits.choosing);
            let below = end.beginning.as_ref();
            end.choice = tail.find_before(below, &choice::STARTS, chooses_model, until)?;
            if end.choice.is_none() {
                // If there wasn't enough time, it's probably still as it was at the start.
                end.choice = tail.find_at_start(&choice::STARTS, chooses_model)?;
            }
        }
        Ok(end)
    }

    /// Where the oldest turn starts that's shown. If that's missing, it's the start of it all.
    fn first_shown(&self) -> usize {
        let shown = &self.starts[..self.starts.len().min(TURNS)];
        shown.last().copied().unwrap_or(0)
    }
}

fn read_tail(
    journal: &Journal,
    start: Instant,
    limits: Limits,
) -> Result<(Tail, Vec<usize>), JournalError> {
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
        let possible = per_second * limits.reading.saturating_sub(time).as_secs_f64();
        let room = limits.most.saturating_sub(tail.size());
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
fn show(task: &Task<'_>, end: &End) -> (Recent, Vec<BlobId>, Inline) {
    let (tail, starts) = (&end.tail, &end.starts);
    let place = end.first_shown();
    let lines = || tail.lines_from(place).filter(|line| !is_asset(line));
    let folder = task.listed.folder.to_string_lossy();
    let mut converter = Converter::new(State::default(), &task.listed.name, &folder, task.models);

    let events = lines().filter_map(|line| Event::read(line).ok());
    let mut replies = events.filter(|it| it.kind == "assistant.message" && it.agent.is_none());
    let model = replies.find_map(|reply| reply.data::<AssistantMessage>().model);
    let mut entries = Entries {
        tail,
        entries: Vec::new(),
        inline: Inline::new(),
        from_files: 0,
    };
    let middle = lines().find_map(|line| Event::read(line).ok());
    let middle = middle.filter(|_| starts.is_empty() && !tail.is_all());
    let choice = end.choice.iter().map(|choice| choice.line.as_slice());
    let choices = tail.lines_before(place).filter(|line| chooses_model(line));
    for line in choice.chain(choices) {
        let _ = converter.read(line, true, &mut entries);
    }
    match (middle, &end.beginning) {
        (Some(first), Some(beginning)) => {
            converter.start_in_the_middle(model, None);
            let _ = converter.read(&beginning.line, true, &mut entries);
            entries.entries.push(middle_missing(first.at));
        }
        (Some(first), None) => {
            let turn = convert::Turn::new(converter.id_in_the_middle(&first), first.at);
            let entry = beginning_missing(&turn, model.clone());
            entries.entries.push(entry);
            converter.start_in_the_middle(model, Some(turn));
        }
        (None, _) => converter.start_in_the_middle(model, None),
    }
    for line in lines() {
        // Whatever goes wrong here goes wrong in the import, too, and that one tells.
        let _ = converter.read(line, true, &mut entries);
    }
    let ending = converter.ending(None);
    entries.entries.extend(ending.loose_ends);
    entries.entries.extend(ending.end);

    let inline = std::mem::take(&mut entries.inline);
    let mut turns = entries.into_turns();
    let mut images = Vec::new();
    for turn in turns.iter_mut().rev() {
        for item in turn.items.iter_mut().rev() {
            match item {
                Item::Call(call) => {
                    if let CallState::Ended(result) = &mut call.state {
                        images.extend(result.parts.iter().filter_map(Part::blob).cloned());
                        images.extend(result.pictures.iter().filter_map(|it| it.blob.clone()));
                        result.leave_out_large();
                    }
                }
                Item::Text { pictures, .. } => {
                    images.extend(pictures.iter().filter_map(|it| it.picture.blob.clone()));
                }
                _ => {}
            }
        }
        images.extend(
            turn.head
                .message
                .parts
                .iter()
                .filter_map(Part::blob)
                .cloned(),
        );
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
            message: note(words::BEGINNING_MISSING),
            model: model.unwrap_or_default(),
            effort: None,
            extra: serde_json::Value::Null,
            work: None,
        },
    }
}

fn middle_missing(at: Timestamp) -> Entry {
    Entry {
        at,
        record: Record::Noted {
            prompt: None,
            message: note(words::MIDDLE_MISSING),
            why: NoteReason::Prompt,
        },
    }
}

fn note(text: &str) -> UserMessage {
    UserMessage {
        author: Author::Sepulkit,
        parts: vec![Part::Text(text.into())],
    }
}

fn chooses_model(line: &[u8]) -> bool {
    Choice::of_line(line).is_some()
}

fn is_asset(line: &[u8]) -> bool {
    line.starts_with(b"{\"type\":\"session.binary_asset\"")
}

/// Nobody waits for this, because syncing a file can take long. The import would get these last.
fn save_images(store: &Store, content: (Tail, Inline), mut images: Vec<BlobId>) {
    let mut known = HashSet::new();
    images.retain(|blob| known.insert(blob.clone()));
    let savers = images.len().min(SAVERS);
    let left = Arc::new((content, Mutex::new(images.into_iter())));
    for _ in 0..savers {
        let (store, left) = (store.clone(), left.clone());
        let work = move || {
            let (content, images) = &*left;
            let next = || images.lock().unwrap_or_else(PoisonError::into_inner).next();
            while let Some(blob) = next() {
                save_image(&store, content, &blob);
            }
        };
        if let Err(error) = thread::Builder::new().spawn(work) {
            tracing::warn!(%error, "couldn't start to save images");
        }
    }
}

fn save_image(store: &Store, (tail, inline): &(Tail, Inline), blob: &BlobId) {
    if store.blobs().read(blob).is_ok() {
        return;
    }
    // If it isn't there, it's further up in the log.
    if let Some(content) = inline.get(blob).cloned().or_else(|| asset(tail, blob))
        && let Err(error) = store.blobs().write(&content)
    {
        tracing::warn!(%error, "couldn't save an image");
    }
}

/// The content of an image that has a line of its own.
fn asset(tail: &Tail, blob: &BlobId) -> Option<Vec<u8>> {
    // Its name is at the start of the line.
    let is_it = |line: &&[u8]| {
        let start = &line[..line.len().min(400)];
        is_asset(line) && memmem::find(start, blob.0.as_bytes()).is_some()
    };
    let line = tail.lines_from(0).find(is_it)?;
    let asset: BinaryAsset<'_> = Event::read(line).ok()?.data();
    BASE64_STANDARD.decode(asset.data.as_bytes()).ok()
}

/// What the main conversation gets.
struct Entries<'a> {
    tail: &'a Tail,
    entries: Vec<Entry>,
    inline: Inline,
    /// See [`MOST_FROM_FILES`].
    from_files: usize,
}

impl Entries<'_> {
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

impl Output for Entries<'_> {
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

    fn size_of_image(&self, id: &BlobId) -> Option<(u32, u32)> {
        match self.inline.get(id) {
            Some(content) => pictures::size(content),
            None => pictures::size(&asset(self.tail, id)?),
        }
    }

    fn copy_image(&mut self, file: &ImageFile<'_>) -> Result<Option<Copied>, ImportError> {
        if let Some(blob) = file.blob
            && self.from_files > MOST_FROM_FILES
        {
            return Ok(Some(Copied {
                blob: blob.clone(),
                media_type: String::new(),
                size: None,
            }));
        }
        Ok(file.find().map(|(copied, content)| {
            self.from_files += content.len();
            self.inline.insert(copied.blob.clone(), content);
            copied
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, ops::ControlFlow, path::PathBuf, sync::atomic::AtomicBool};

    use sepulkit_core::id::SessionId;

    use super::*;
    use crate::{
        Client, Models,
        copilot::{Listed, Stamp},
        names::session_id,
    };

    /// It's too long to be read as a whole, but the user still sees what it's about, and it doesn't
    /// become another turn later.
    #[test]
    fn a_very_long_turn_has_its_real_start() {
        let folder = tempfile::tempdir().unwrap();
        let event = |number: u32, kind: &str, data: &str| {
            let at = format!("2026-01-01T00:00:{number:02}Z");
            format!(
                "{{\"type\":\"{kind}\",\"data\":{data},\"id\":\"{number}\",\"timestamp\":\"{at}\"}}\n"
            )
        };
        let reply = |text: &str| format!("{{\"content\":\"{text}\",\"model\":\"m\"}}");
        let filler = "x".repeat(FIRST / 2);
        let log: String = [
            event(
                0,
                "session.start",
                "{\"selectedModel\":\"m\",\"reasoningEffort\":\"high\"}",
            ),
            event(
                1,
                "session.model_change",
                "{\"newModel\":\"m\",\"reasoningEffort\":\"low\"}",
            ),
            event(10, "session.resume", "{}"),
            event(2, "user.message", "{\"content\":\"One\"}"),
            event(3, "user.message", "{\"content\":\"Two\"}"),
            // Neither of these starts a turn.
            event(
                4,
                "user.message",
                "{\"content\":\"\",\"source\":\"autopilot\"}",
            ),
            event(5, "assistant.message", &reply("user.message")),
            event(6, "assistant.message", &reply(&filler)),
            event(7, "assistant.message", &reply(&filler)),
            event(8, "assistant.message", &reply(&filler)),
            event(9, "assistant.message", &reply("The end.")),
        ]
        .concat();
        fs::write(folder.path().join("events.jsonl"), log).unwrap();

        let store = Store::open_for_simulation(&folder.path().join("own"), 1).unwrap();
        let listed = Listed {
            name: "a".into(),
            place: folder.path().into(),
            title: String::new(),
            folder: PathBuf::new(),
            created: Timestamp::default(),
            changed: Timestamp::default(),
            is_archived: false,
            client: Client::Cli,
            stamp: Stamp::default(),
            copy_of: None,
            project: None,
            is_chat: false,
            started_by: Default::default(),
            is_uncertain: false,
        };
        let task = Task {
            store: &store,
            listed: &listed,
            models: &Models::default(),
            limits: Default::default(),
        };
        let recent = |looking, choosing| {
            let limits = Limits {
                most: FIRST,
                reading: Duration::from_secs(60),
                looking: Duration::from_secs(looking),
                choosing: Duration::from_secs(choosing),
            };
            recent_within(&task, limits).unwrap()
        };
        let Recent { turns, has_older } = recent(60, 60);
        // It's still what was chosen at the start.
        assert_eq!(recent(60, 0).turns, turns);
        // Without enough time, there's only its end.
        let hasty = recent(0, 0);

        let go_on = &mut |_| ControlFlow::Continue(());
        task.run(0, &AtomicBool::new(true), go_on).unwrap();
        let reader = store.read(SessionId(session_id("a", 0))).unwrap();
        let heads = reader.heads(None, 9).unwrap();
        let imported = reader.turn(heads[1].id).unwrap().unwrap();
        assert!(has_older && heads.len() == 2);
        let [turn] = &turns[..] else {
            panic!("{} turns", turns.len());
        };
        assert_eq!(turn.head, imported.head);
        assert_eq!(turn.head.effort.as_deref(), Some("low"));
        assert_eq!(turn.items.last(), imported.items.last());
        let is_note = |item: &Item| {
            let text = words::MIDDLE_MISSING;
            matches!(item, Item::Note { message, .. } if *message == note(text))
        };
        assert!(is_note(&turn.items[0]) && turn.items.len() < imported.items.len());

        assert_eq!(hasty.turns[0].items, turn.items[1..]);
        assert_ne!(hasty.turns[0].head.id, turn.head.id);
        assert_eq!(hasty.turns[0].head.message, note(words::BEGINNING_MISSING));
    }
}
