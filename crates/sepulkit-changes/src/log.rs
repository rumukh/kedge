//! A file that remembers what somebody has seen, in case Sepulkit ends in the middle of it.
//!
//! Each entry is a line of JSON, and nothing is ever changed in there. What's in a file of the project comes once, behind
//! the entry that names its hash. If the last entry isn't complete, or if something is damaged, what came before that
//! still counts.
//!
//! Another version may go on with it, so this may only grow: a kind that somebody doesn't know is skipped.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    slice,
    sync::Arc,
};

use sepulkit_core::{id::PromptId, time::Timestamp};
use sepulkit_tools::Hidden;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    look::{Learned, Look},
    rules::{Blind, Command, Edit, Undone},
    state::{Hash, State},
};

/// With more than this, it only gets what isn't the content of a file.
const LARGEST: u64 = 16 << 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// It always starts with this.
    Begun(Begun),
    /// It begins, or it has ended. In both cases, that's all about it.
    Command(Command),
    /// A call has ended, and it was about these edits.
    Edits {
        call: Box<str>,
        edits: Vec<Edit>,
    },
    Look(Look, Learned),
    OtherEdit(Edit),
    /// Like one of this agent, it can come more than once.
    OtherCommand(Command),
    /// Something of this turn was taken back, or put back again. What that has done to the file is an edit, too.
    Undone(Undone),
    /// Since then, the times of files say nothing any more.
    ClockWasSetBack,
    /// There's Git by now, and this is the top of its project.
    Found(PathBuf),
    /// Nobody can look any more, or for another reason.
    Blind(Blind),
    /// Sepulkit has ended, and nothing is missing.
    Closed(Timestamp),
    /// Somebody goes on with it. Between the two times, nobody was there.
    Opened {
        at: Timestamp,
        since: Timestamp,
        #[serde(default)]
        has_crashed: bool,
    },
}

impl Entry {
    /// When all of that has happened. Not the times of files.
    pub(crate) fn times(&mut self) -> Vec<&mut Timestamp> {
        fn of_edit(edit: &mut Edit) -> [&mut Timestamp; 2] {
            [&mut edit.begun, &mut edit.ended]
        }
        match self {
            Self::Begun(it) => vec![&mut it.at],
            Self::Command(it) | Self::OtherCommand(it) => {
                let checks = it.checks.iter_mut();
                let checks = checks.flat_map(|it| [&mut it.begun, &mut it.ended]);
                let own = [Some(&mut it.begun), it.ended.as_mut()];
                own.into_iter().flatten().chain(checks).collect()
            }
            Self::Edits { edits, .. } => edits.iter_mut().flat_map(of_edit).collect(),
            Self::OtherEdit(edit) => of_edit(edit).into(),
            Self::Undone(undone) => vec![&mut undone.at],
            Self::Look(look, _) => vec![&mut look.begun, &mut look.ended],
            Self::Opened { at, since, .. } => vec![at, since],
            Self::Closed(at) => vec![at],
            Self::ClockWasSetBack | Self::Found(_) | Self::Blind(_) => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Begun {
    /// The first turn that it's about.
    pub turn: PromptId,
    pub at: Timestamp,
    /// The folder of the session.
    pub folder: PathBuf,
    /// The top of its project, if Git knows it.
    #[serde(default)]
    pub top: Option<PathBuf>,
    /// Otherwise, that's why nobody can look.
    #[serde(default)]
    pub blind: Blind,
    /// The agent has only talked since a time that nobody knows anything about. So nobody knows what has changed before
    /// this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_gap: bool,
    /// The turn has begun before that, and nobody has watched it then, because an earlier version was at work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub came_late: bool,
    /// On Windows, a copy has the time of the last change of its original.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copies_keep_time: bool,
}

impl Begun {
    /// Names of files start there.
    pub fn base(&self) -> &Path {
        self.top.as_ref().unwrap_or(&self.folder)
    }
}

/// The line before the content of a file.
#[derive(Serialize, Deserialize)]
struct Text {
    text: Hash,
    size: usize,
}

/// Where it is, and what mustn't be in there.
#[derive(Clone, Debug, Default)]
pub struct Place {
    pub path: PathBuf,
    pub hidden: Hidden,
}

pub struct Log {
    place: Place,
    file: File,
    /// What's in there already.
    texts: HashSet<Hash>,
    size: u64,
}

impl Log {
    /// Starts a new one. What was there before is gone.
    pub fn new(place: &Place) -> io::Result<Self> {
        let path = &place.path;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        drop(File::create(path)?);
        Ok(Self {
            place: place.clone(),
            file: OpenOptions::new().append(true).open(path)?,
            texts: HashSet::new(),
            size: 0,
        })
    }

    /// Goes on with one. Returns what's in there, and whether the end is missing.
    pub fn open(place: &Place) -> io::Result<(Self, Vec<Entry>, bool)> {
        let path = &place.path;
        let bytes = fs::read(path)?;
        let Read {
            entries,
            texts,
            size,
        } = read(&bytes);
        let file = OpenOptions::new().write(true).open(path)?;
        // Nothing may come after half an entry.
        file.set_len(size as u64)?;
        drop(file);
        let log = Self {
            place: place.clone(),
            file: OpenOptions::new().append(true).open(path)?,
            texts: texts.into_keys().collect(),
            size: size as u64,
        };
        Ok((log, entries, size < bytes.len()))
    }

    pub fn write(&mut self, entry: &Entry) -> io::Result<()> {
        let mut all = Vec::new();
        for file in files_in(entry).flatten() {
            let (Some(hash), Some(text)) = (&file.hash, &file.text) else {
                continue;
            };
            let is_small = self.size + ((all.len() + text.len()) as u64) < LARGEST;
            if !is_small || self.texts.contains(hash) {
                continue;
            }
            // With a key, it's like a file that's too large: after a restart, nobody knows any more what was in there.
            if !self.place.hidden.is_in(&**text) {
                self.texts.insert(hash.clone());
                let about = Text {
                    text: hash.clone(),
                    size: text.len(),
                };
                serde_json::to_writer(&mut all, &about)?;
                all.push(b'\n');
                all.extend_from_slice(text.as_bytes());
                all.push(b'\n');
            }
        }
        serde_json::to_writer(&mut all, entry)?;
        all.push(b'\n');
        // In one piece, so there's hardly ever half of it.
        self.file.write_all(&all)?;
        self.size += all.len() as u64;
        Ok(())
    }

    /// Whatever is in there by now survives a power cut.
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    pub fn place(&self) -> &Place {
        &self.place
    }
}

/// Without it, a restart knows that it knows nothing.
pub fn remove(path: &Path) {
    if let Err(problem) = fs::remove_file(path)
        && problem.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %problem, "couldn't remove what was seen in a turn");
    }
}

struct Read {
    entries: Vec<Entry>,
    texts: HashMap<Hash, Arc<str>>,
    /// Up to there, it's complete.
    size: usize,
}

fn read(bytes: &[u8]) -> Read {
    let mut read = Read {
        entries: Vec::new(),
        texts: HashMap::new(),
        size: 0,
    };
    let mut rest = bytes;
    while let Some(next) = next(&mut rest) {
        match next {
            Next::Text(hash, text) => drop(read.texts.insert(hash, text)),
            Next::Entry(entry) => read.entries.push(*entry),
            Next::Unknown => {}
        }
        read.size = bytes.len() - rest.len();
    }
    for entry in &mut read.entries {
        for file in files_in_mut(entry).flatten() {
            file.text = file
                .hash
                .as_ref()
                .and_then(|hash| read.texts.get(hash))
                .cloned();
        }
    }
    read
}

enum Next {
    Text(Hash, Arc<str>),
    Entry(Box<Entry>),
    /// From a newer version.
    Unknown,
}

/// `None` if there's nothing more that's complete.
fn next(rest: &mut &[u8]) -> Option<Next> {
    let end = rest.iter().position(|byte| *byte == b'\n')?;
    let (line, after) = (str::from_utf8(&rest[..end]).ok()?, &rest[end + 1..]);
    if let Ok(Text { text: hash, size }) = serde_json::from_str(line) {
        let (text, after) = after.split_at_checked(size)?;
        let after = after.strip_prefix(b"\n")?;
        // A power cut can leave anything there.
        if Hash::of(text) != hash {
            return None;
        }
        *rest = after;
        return Some(Next::Text(hash, str::from_utf8(text).ok()?.into()));
    }
    let _: &RawValue = serde_json::from_str(line).ok()?;
    *rest = after;
    Some(match serde_json::from_str(line) {
        Ok(entry) => Next::Entry(entry),
        Err(_) => Next::Unknown,
    })
}

/// All files that an entry says something about.
fn files_in(entry: &Entry) -> impl Iterator<Item = &State> {
    let (look, learned) = match entry {
        Entry::Look(look, learned) => (Some(look), Some(learned)),
        _ => (None, None),
    };
    let edits = match entry {
        Entry::Edits { edits, .. } => &edits[..],
        Entry::OtherEdit(edit) => slice::from_ref(edit),
        _ => &[],
    };
    let edits = edits.iter().flat_map(|edit| [&edit.before, &edit.after]);
    let changes = look.into_iter().flat_map(|look| look.changes.values());
    let same = look.into_iter().flat_map(|look| look.same.values());
    let files = learned.into_iter().flat_map(|it| it.files.values());
    changes
        .flat_map(|change| [&change.before, &change.after])
        .chain(same)
        .chain(files.map(|file| &file.state))
        .chain(edits)
}

fn files_in_mut(entry: &mut Entry) -> impl Iterator<Item = &mut State> {
    let (mut look, mut learned, mut edits) = (None, None, Default::default());
    match entry {
        Entry::Look(all, also) => (look, learned) = (Some(all), Some(also)),
        Entry::Edits { edits: all, .. } => edits = &mut all[..],
        Entry::OtherEdit(edit) => edits = slice::from_mut(edit),
        _ => {}
    }
    let edits = edits.iter_mut();
    let edits = edits.flat_map(|edit| [&mut edit.before, &mut edit.after]);
    let (changes, same) = match look {
        Some(look) => (Some(&mut look.changes), Some(&mut look.same)),
        None => (None, None),
    };
    let changes = changes.into_iter().flat_map(|it| it.values_mut());
    let same = same.into_iter().flat_map(|it| it.values_mut());
    let files = learned.into_iter().flat_map(|it| it.files.values_mut());
    changes
        .flat_map(|change| [&mut change.before, &mut change.after])
        .chain(same)
        .chain(files.map(|file| &mut file.state))
        .chain(edits)
}
