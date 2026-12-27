//! The event logs of a session, read as if they were one file.
//!
//! Usually there's only `events.jsonl`, with one event per line, and Copilot only ever adds to it.
//! There are two exceptions:
//!
//! - **Going back.** If the user goes back to an earlier prompt, Copilot cuts off everything from
//!   there on. The next events follow in its place, and nothing says that there was something.
//! - **Rotation.** Copilot can be told to start a new file when one gets too large. The old one is
//!   renamed to `events.1.jsonl` and so on. The new one starts with a link to it, and then repeats
//!   the events that Copilot needs to go on. Those are marked as `checkpoint`.

use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use memchr::{memchr, memmem, memrchr};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use sha2::{Digest, Sha256};

use crate::{event::Event, files::read_at};

/// The newest file.
const HEAD: &str = "events.jsonl";

/// How much is read at once.
const PIECE: usize = 4 * 1024 * 1024;

/// Longer lines are skipped. The longest one that was ever seen had 24 MB.
const LONGEST: usize = 256 * 1024 * 1024;

/// How much of what's before a place is enough to recognise it. Every event has a random ID, so
/// no two places have the same.
const BEFORE: usize = 256;

#[derive(Debug, thiserror::Error)]
pub(crate) enum JournalError {
    /// Something other than an addition. What was read before is still right.
    #[error("Copilot has changed the file in the meantime")]
    Changed,
    #[error(transparent)]
    Disk(#[from] io::Error),
}

/// Where the logs of a session are.
#[derive(Clone, Debug)]
pub(crate) struct Journal {
    /// The oldest first. Never empty.
    files: Vec<PathBuf>,
    /// See [`Journal::is_cut`]. Then the repeated events are all there is of it.
    is_cut: bool,
}

/// A place between two lines. Later it can be found again, also if the file has been renamed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bookmark {
    offset: u64,
    /// The hash of what's right before it.
    before: String,
}

impl Bookmark {
    fn new(offset: u64, text: &[u8]) -> Self {
        let before = &text[text.len().saturating_sub(BEFORE)..];
        let hash = Sha256::digest(before);
        let hash = hash[..16].iter().map(|byte| format!("{byte:02x}"));
        Self {
            offset,
            before: hash.collect(),
        }
    }
}

impl Journal {
    /// Fails if there's no log at all.
    pub fn find(folder: &Path) -> io::Result<Self> {
        let mut files = vec![folder.join(HEAD)];
        loop {
            let Some(name) = previous(&files[0])? else {
                return Ok(Self {
                    files,
                    is_cut: false,
                });
            };
            let file = folder.join(&name);
            // The name comes from a file, so it could be anything.
            if !is_archive(&name) || files.contains(&file) || !file.exists() {
                return Ok(Self {
                    files,
                    is_cut: true,
                });
            }
            files.insert(0, file);
        }
    }

    /// Whether an older file is missing.
    pub fn is_cut(&self) -> bool {
        self.is_cut
    }

    fn holds(&self, file: usize, bookmark: &Bookmark) -> io::Result<Option<Vec<u8>>> {
        let start = bookmark.offset.saturating_sub(BEFORE as u64);
        let mut before = vec![0; (bookmark.offset - start) as usize];
        let (read, _) = read_at(&self.files[file], start, &mut before)?;
        let is_it = read == before.len() && Bookmark::new(bookmark.offset, &before) == *bookmark;
        Ok(is_it.then_some(before))
    }
}

/// The name of the file that was there before this one.
fn previous(file: &Path) -> io::Result<Option<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Link {
        previous_file: String,
    }
    let mut start = [0; 4096];
    let (read, _) = read_at(file, 0, &mut start)?;
    let line = start[..read].split(|byte| *byte == b'\n').next();
    let event = line.and_then(|line| Event::read(line).ok());
    let link = event.filter(|event| event.kind == "session.journal_link");
    let link = link.and_then(|link| serde_json::from_str::<Link>(link.data.get()).ok());
    Ok(link.map(|link| link.previous_file))
}

/// Whether it's a name like `events.12.jsonl`.
fn is_archive(name: &str) -> bool {
    let number = name
        .strip_prefix("events.")
        .and_then(|name| name.strip_suffix(".jsonl"));
    number.is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub(crate) enum Line<'a> {
    /// Usually an event as JSON.
    Text(&'a [u8]),
    /// It's too long, or it breaks off although nobody writes to this file any more.
    Broken,
}

/// Goes through a journal from the oldest line to the newest.
pub(crate) struct Lines {
    journal: Journal,
    file: usize,
    /// Where `text` starts in the file.
    offset: u64,
    /// The part of the file that's in memory: first what's already done, then what's left.
    text: Vec<u8>,
    done: usize,
    /// Up to here there's no end of a line in what's left.
    searched: usize,
    /// What was read of earlier files.
    earlier: u64,
}

impl Lines {
    pub fn new(journal: Journal) -> Self {
        Self {
            journal,
            file: 0,
            offset: 0,
            text: Vec::new(),
            done: 0,
            searched: 0,
            earlier: 0,
        }
    }

    /// Goes on from a bookmark. `None` if this place isn't there any more, because the user went
    /// back to somewhere before it, or because the file was replaced.
    pub fn from(journal: Journal, bookmark: &Bookmark) -> io::Result<Option<Self>> {
        for file in (0..journal.files.len()).rev() {
            if let Some(before) = journal.holds(file, bookmark)? {
                let earlier = journal.files[..file].iter();
                let earlier = earlier.map(|file| file.metadata().map_or(0, |it| it.len()));
                return Ok(Some(Self {
                    earlier: earlier.sum(),
                    file,
                    offset: bookmark.offset - before.len() as u64,
                    done: before.len(),
                    searched: before.len(),
                    text: before,
                    journal,
                }));
            }
        }
        Ok(None)
    }

    /// After the last line that was returned.
    pub fn bookmark(&self) -> Bookmark {
        Bookmark::new(self.offset + self.done as u64, &self.text[..self.done])
    }

    /// How many bytes are done, of all files together.
    pub fn progress(&self) -> u64 {
        self.earlier + self.offset + self.done as u64
    }

    /// How large all files are together.
    pub fn size(&self) -> u64 {
        let sizes = self.journal.files.iter().map(|file| file.metadata());
        sizes.map(|it| it.map_or(0, |it| it.len())).sum()
    }

    /// The folder with the files.
    pub fn folder(&self) -> &Path {
        self.journal.files[0].parent().unwrap_or(Path::new(""))
    }

    /// Whether the next line is in the oldest file, and an even older one is missing. Then what it
    /// repeats is nowhere else.
    pub fn repeats_what_is_missing(&self) -> bool {
        self.file == 0 && self.journal.is_cut
    }

    /// The next line that isn't empty. `None` at the end, or if the last line isn't complete yet.
    pub fn next(&mut self) -> Result<Option<Line<'_>>, JournalError> {
        let mut is_too_long = false;
        loop {
            if let Some(end) = memchr(b'\n', &self.text[self.searched..]) {
                let (start, end) = (self.done, self.searched + end);
                self.done = end + 1;
                self.searched = self.done;
                if is_too_long {
                    return Ok(Some(Line::Broken));
                }
                if !self.text[start..end].trim_ascii().is_empty() {
                    return Ok(Some(Line::Text(&self.text[start..end])));
                }
                continue;
            }
            self.searched = self.text.len();
            if self.text.len() - self.done > LONGEST {
                is_too_long = true;
                self.done = self.text.len();
            }
            if self.read_more()? {
                continue;
            }
            // The end of this file. The last line may not have an end.
            let start = self.done;
            let rest = self.text[start..].trim_ascii();
            let is_nothing = rest.is_empty() && !is_too_long;
            if serde_json::from_slice::<IgnoredAny>(rest).is_ok() {
                self.done = self.text.len();
                return Ok(Some(Line::Text(&self.text[start..])));
            }
            if self.file + 1 == self.journal.files.len() {
                // Somebody may be writing it right now.
                return Ok(None);
            }
            self.earlier += self.offset + self.text.len() as u64;
            self.file += 1;
            self.offset = 0;
            self.text.clear();
            self.done = 0;
            self.searched = 0;
            if !is_nothing {
                return Ok(Some(Line::Broken));
            }
        }
    }

    /// Returns `false` at the end of the file. If it fails, everything stays as it was.
    fn read_more(&mut self) -> Result<bool, JournalError> {
        // Keep what's needed for the next bookmark.
        let gone = self.done.saturating_sub(BEFORE);
        self.text.drain(..gone);
        self.offset += gone as u64;
        self.done -= gone;
        self.searched -= gone;

        // Some of what's there already is read once more, to see whether it's still the same file.
        let known = self.text.len().min(BEFORE);
        let start = self.text.len() - known;
        let before = self.text[start..].to_vec();
        self.text.resize(start + known + PIECE, 0);
        let file = &self.journal.files[self.file];
        let problem = match read_at(file, self.offset + start as u64, &mut self.text[start..]) {
            Ok((read, _)) if read >= known && self.text[start..][..known] == before => {
                self.text.truncate(start + read);
                return Ok(read > known);
            }
            Ok(_) => JournalError::Changed,
            Err(error) => error.into(),
        };
        self.text.truncate(start);
        self.text.extend(before);
        Err(problem)
    }
}

/// The line that starts here, unless it's very long.
fn read_line(file: &Path, start: u64) -> io::Result<Option<Vec<u8>>> {
    const FIRST: usize = 64 * 1024;
    const MOST: usize = 16 * 1024 * 1024;
    let mut line = vec![0; FIRST];
    loop {
        let (read, _) = read_at(file, start, &mut line)?;
        if let Some(end) = memchr(b'\n', &line[..read]) {
            line.truncate(end);
            return Ok(Some(line));
        }
        if read < line.len() || line.len() >= MOST {
            return Ok(None);
        }
        line.resize(line.len() * 4, 0);
    }
}

fn lines_of(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = text;
    let lines = std::iter::from_fn(move || {
        let end = memchr(b'\n', rest).unwrap_or(rest.len());
        let line;
        (line, rest) = rest.split_at(end);
        rest = rest.get(1..).unwrap_or_default();
        (!line.is_empty() || !rest.is_empty()).then_some(line)
    });
    lines.filter(|line| !line.trim_ascii().is_empty())
}

/// A line somewhere in a journal.
pub(crate) struct Place {
    offset: u64,
    pub line: Vec<u8>,
}

/// The newest part of a journal, to look at the end first.
pub(crate) struct Tail {
    file: PathBuf,
    /// Where `text` starts.
    offset: u64,
    text: Vec<u8>,
}

impl Tail {
    /// Only looks at the newest file. If there was a rotation, that one also has what's needed of
    /// the older ones.
    pub fn new(journal: &Journal) -> io::Result<Self> {
        let file = journal.files[journal.files.len() - 1].clone();
        let length = file.metadata()?.len();
        Ok(Self {
            file,
            offset: length,
            text: Vec::new(),
        })
    }

    /// How many bytes were read.
    pub fn size(&self) -> usize {
        self.text.len()
    }

    /// Whether the file has been read as a whole.
    pub fn is_all(&self) -> bool {
        self.offset == 0
    }

    /// Reads up to this many bytes more of what's before.
    pub fn read_more(&mut self, size: usize) -> Result<(), JournalError> {
        let size = self.offset.min(size as u64) as usize;
        let known = self.text.len().min(BEFORE);
        let mut text = vec![0; size + known];
        let offset = self.offset - size as u64;
        let (read, _) = read_at(&self.file, offset, &mut text)?;
        if read < text.len() || text[size..] != self.text[..known] {
            return Err(JournalError::Changed);
        }
        text.truncate(size);
        text.append(&mut self.text);
        self.text = text;
        self.offset = offset;
        Ok(())
    }

    /// Looks through what comes before all of this, without keeping it: for the newest line that
    /// has one of these starts and fits. `None` if there's none, or if it takes until after this
    /// time.
    ///
    /// If `below` is an earlier find, this only looks further up.
    pub fn find_before(
        &self,
        below: Option<&Place>,
        starts: &[&str],
        fits: impl Fn(&[u8]) -> bool,
        until: Instant,
    ) -> Result<Option<Place>, JournalError> {
        let after_break: Vec<String> = starts.iter().map(|it| format!("\n{it}")).collect();
        let finders: Vec<_> = after_break.iter().map(memmem::FinderRev::new).collect();
        let longest = after_break.iter().map(String::len).max().unwrap_or(1);
        let mut text = vec![0; PIECE + longest];
        let mut end = below.map_or(self.offset, |below| below.offset);
        let find = |offset: u64, end: u64| -> io::Result<Option<Place>> {
            let line = read_line(&self.file, offset)?;
            let line = line.filter(|line| offset < end && fits(line));
            Ok(line.map(|line| Place { offset, line }))
        };
        while end > 0 && Instant::now() < until {
            let offset = end.saturating_sub(PIECE as u64);
            // A little more, because half of it could be in what was read before.
            let size = (end - offset) as usize + longest - 1;
            let (read, _) = read_at(&self.file, offset, &mut text[..size])?;
            let mut rest = &text[..read];
            while let Some(found) = finders.iter().filter_map(|it| it.rfind(rest)).max() {
                if let Some(place) = find(offset + found as u64 + 1, end)? {
                    return Ok(Some(place));
                }
                rest = &rest[..found];
            }
            // There's no line break before the first line.
            let is_it = |start: &&str| text[..read].starts_with(start.as_bytes());
            if offset == 0 && starts.iter().any(is_it) {
                return Ok(find(0, end)?);
            }
            end = offset;
        }
        Ok(None)
    }

    /// The same, but only right at the start of the file. That takes no time.
    pub fn find_at_start(
        &self,
        starts: &[&str],
        fits: impl Fn(&[u8]) -> bool,
    ) -> Result<Option<Place>, JournalError> {
        const START: u64 = 64 * 1024;
        let below = Place {
            offset: self.offset.min(START),
            line: Vec::new(),
        };
        let until = Instant::now() + Duration::from_secs(1);
        self.find_before(Some(&below), starts, fits, until)
    }

    /// All complete lines, the newest first, with the place where each starts.
    pub fn lines(&self) -> impl Iterator<Item = (usize, &[u8])> {
        let mut end = self.text.len();
        let mut is_last = true;
        std::iter::from_fn(move || {
            loop {
                if end == 0 {
                    return None;
                }
                let start = memrchr(b'\n', &self.text[..end]).map_or(0, |it| it + 1);
                let line = &self.text[start..end];
                let is_whole = start > 0 || self.is_all();
                end = start.saturating_sub(1);
                let is_growing = is_last && serde_json::from_slice::<IgnoredAny>(line).is_err();
                is_last = false;
                if is_whole && !is_growing && !line.trim_ascii().is_empty() {
                    return Some((start, line));
                }
            }
        })
    }

    /// All lines from this place on, the oldest first.
    pub fn lines_from(&self, start: usize) -> impl Iterator<Item = &[u8]> {
        lines_of(&self.text[start..])
    }

    /// All lines before this place, the oldest first. The first one may be incomplete.
    pub fn lines_before(&self, end: usize) -> impl Iterator<Item = &[u8]> {
        lines_of(&self.text[..end])
    }
}
