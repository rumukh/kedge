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
    ops::Range,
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

/// The same for those who don't need images. With larger pieces, most of each image would be in memory
/// before anybody knows that it is one.
const SMALL_PIECE: usize = 512 * 1024;

/// How a line with an image starts. Three quarters of all bytes are in these.
const IMAGE: &[u8] = b"{\"type\":\"session.binary_asset\"";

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
    /// A large image that nobody has read, see [`Lines::without_images`].
    Image,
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
    /// How much is read at once.
    piece: usize,
    skips_images: bool,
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
            piece: PIECE,
            skips_images: false,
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
                    piece: PIECE,
                    skips_images: false,
                }));
            }
        }
        Ok(None)
    }

    /// Goes past large images without reading them. Each is a [`Line::Image`] then.
    pub fn without_images(self) -> Self {
        Self {
            piece: SMALL_PIECE,
            skips_images: true,
            ..self
        }
    }

    /// Something was changed. Maybe a file has only got another name, and then the next line is still
    /// there. Returns whether it is.
    pub fn find_again(&mut self) -> io::Result<bool> {
        let journal = Journal::find(self.folder())?;
        let Some(found) = Self::from(journal, &self.bookmark())? else {
            return Ok(false);
        };
        *self = Self {
            piece: self.piece,
            skips_images: self.skips_images,
            ..found
        };
        Ok(true)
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
        if self.skips_images && self.skip_image()? {
            return Ok(Some(Line::Image));
        }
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

    /// If the next line has a large image, goes to its end without reading all of it. Returns whether it
    /// has.
    fn skip_image(&mut self) -> Result<bool, JournalError> {
        let line = &self.text[self.done..];
        let may_be_one = line.starts_with(IMAGE) || IMAGE.starts_with(line);
        if may_be_one && line.len() < BEFORE_IMAGE {
            self.read_more()?;
        }
        let Some(image) = image_in(&self.text[self.done..]) else {
            return Ok(false);
        };
        let end = self.done + image.end;
        if end < self.text.len() {
            // Now it doesn't matter any more.
            return Ok(false);
        }
        // The end of the image is there again, for the next bookmark and to see whether it really is one.
        let offset = self.offset + (end - BEFORE) as u64;
        let mut text = vec![0; BEFORE + self.piece];
        let (read, _) = read_at(&self.journal.files[self.file], offset, &mut text)?;
        text.truncate(read);
        let Some((image, rest)) = text.split_at_checked(BEFORE) else {
            return Ok(false);
        };
        let is_base64 = |byte: &u8| byte.is_ascii_alphanumeric() || b"+/=".contains(byte);
        let is_it = image.iter().all(is_base64) && rest.first() == Some(&b'"');
        let Some(end) = memchr(b'\n', rest).filter(|_| is_it) else {
            return Ok(false);
        };
        self.offset = offset;
        self.text = text;
        self.done = BEFORE + end + 1;
        self.searched = self.done;
        Ok(true)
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
        self.text.resize(start + known + self.piece, 0);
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

/// In a line with an image, this is more than enough for everything that comes before it.
const BEFORE_IMAGE: usize = 2 * 1024;

/// Where the image is in the line that starts here, in Base64. `None` if it has none, or if it doesn't say
/// before that how large the image is.
fn image_in(text: &[u8]) -> Option<Range<usize>> {
    if !text.starts_with(IMAGE) {
        return None;
    }
    let after = |name: &[u8], text: &[u8]| Some(memmem::find(text, name)? + name.len());
    let line = &text[..text.len().min(BEFORE_IMAGE)];
    let line = line.split(|byte| *byte == b'\n').next()?;
    let start = after(b"\"data\":\"", line)?;
    let size = &line[after(b"\"byteLength\":", &line[..start])?..start];
    let digits = size.iter().take_while(|byte| byte.is_ascii_digit());
    let size: usize = str::from_utf8(&size[..digits.count()]).ok()?.parse().ok()?;
    // Four characters stand for three bytes.
    Some(start..start.checked_add(size.div_ceil(3).checked_mul(4)?)?)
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// What a line has to say without its image, and the place behind it.
    fn read(lines: &mut Lines) -> Vec<(String, Bookmark)> {
        let mut all = Vec::new();
        while let Some(line) = lines.next().unwrap() {
            let said = match line {
                Line::Text(line) if line.starts_with(IMAGE) => "image".into(),
                Line::Text(line) => String::from_utf8_lossy(line).into_owned(),
                Line::Image => "skipped".into(),
                Line::Broken => "broken".into(),
            };
            all.push((said, lines.bookmark()));
        }
        all
    }

    fn places(read: &[(String, Bookmark)]) -> Vec<Bookmark> {
        read.iter().map(|(_, place)| place.clone()).collect()
    }

    fn without_images(read: &[(String, Bookmark)]) -> Vec<&str> {
        let said = read.iter().map(|(said, _)| &**said);
        said.filter(|said| !["image", "skipped"].contains(said))
            .collect()
    }

    fn image(size: usize, said: usize) -> String {
        let content = "iVBO".repeat(size.div_ceil(3));
        format!(
            r#"{{"type":"session.binary_asset","data":{{"byteLength":{said},"data":"{content}"}},"id":"1"}}"#
        )
    }

    fn text(number: u32) -> String {
        format!(r#"{{"type":"user.message","id":"{number}"}}"#)
    }

    #[test]
    fn large_images_dont_have_to_be_read() {
        const LARGE: usize = 2 * SMALL_PIECE;
        let lines = [
            image(LARGE, LARGE),
            text(1),
            // It's in memory already.
            image(3_000, 3_000),
            image(LARGE, LARGE),
            image(LARGE, LARGE),
            text(2),
            // These say something else than what's there.
            image(LARGE, LARGE - 30),
            image(LARGE, LARGE * 100),
            image(LARGE, LARGE).replace("byteLength", "bytes"),
            text(3),
            image(LARGE, LARGE),
            text(4),
        ];
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(HEAD), lines.join("\n") + "\n").unwrap();
        let journal = Journal::find(folder.path()).unwrap();

        let all = read(&mut Lines::new(journal.clone()));
        let quick = read(&mut Lines::new(journal.clone()).without_images());
        assert_eq!(places(&quick), places(&all));
        let skipped = quick.iter().filter(|(said, _)| said == "skipped").count();
        assert_eq!(skipped, 4);
        let texts = [1, 2, 3, 4].map(text);
        assert_eq!(without_images(&all), texts);
        assert_eq!(without_images(&quick), texts);

        // The rest is the same from each of these places.
        for (number, (_, place)) in all.iter().enumerate() {
            let rest = Lines::from(journal.clone(), place).unwrap().unwrap();
            let rest = read(&mut rest.without_images());
            assert_eq!(without_images(&rest), without_images(&all[number + 1..]));
        }
    }

    #[test]
    fn an_image_that_somebody_is_still_writing_isnt_there_yet() {
        let size = 3 * SMALL_PIECE;
        let whole = image(size, size);
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(HEAD);
        fs::write(&file, &whole[..whole.len() / 2]).unwrap();
        let journal = Journal::find(folder.path()).unwrap();
        let mut lines = Lines::new(journal).without_images();
        assert!(lines.next().unwrap().is_none());

        fs::write(&file, format!("{whole}\n{}\n", text(1))).unwrap();
        let said: Vec<_> = read(&mut lines).into_iter().map(|(said, _)| said).collect();
        assert_eq!(said, ["skipped".to_owned(), text(1)]);
    }
}
