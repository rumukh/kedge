//! What becomes of the output of a command: text for the model, which is limited, text for the
//! user while the command runs, and a file with everything.

use std::{
    borrow::Cow,
    fs::{self, File},
    io::{self, Write},
    mem,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::mask::Mask;
use crate::hidden::{Hidden, HiddenStream};

/// How many bytes the model gets from the beginning, and the same number from the end.
///
/// These are bytes and not characters, because that's closer to the number of tokens.
const HALF: usize = 12_000;

/// How much it gets of what comes after its call has returned. Nothing ever clears this from the
/// conversation, and in most cases the end says how it went.
pub const LAST: usize = 4_000;

/// A message for a terminal, such as a title or a link, is hardly ever longer than this. If more is
/// taken for one, it may just as well be a file with odd bytes in it.
const LONGEST_MESSAGE: usize = 2_000;

/// A command that never stops writing would fill the disk. So its beginning is kept, and then only the
/// latest, in two files of this size that take turns.
const LARGEST_FILE: u64 = 50 << 20;

/// How much of the latest output is there for somebody who takes a look.
pub const RECENT: usize = 8_000;

/// How often the user gets new output. More often only costs time.
const LIVE_INTERVAL: Duration = Duration::from_millis(50);
/// If more than this comes in between, the user only gets the end of it.
const LIVE_AMOUNT: usize = 32 * 1024;

pub struct Output {
    /// Everything goes through this first, so there's no key of the user in any of the others.
    hidden: HiddenStream,
    /// Comes after that. Otherwise, one of its values could cut a key into pieces that nobody recognises.
    mask: Mask,
    cleaner: Cleaner,
    excerpt: Excerpt,
    file: Saved,
    show: Arc<dyn Fn(&str) + Send + Sync>,
    unseen: String,
    shown: Option<Instant>,
    recent: String,
    /// When the command has last written something.
    last: Instant,
}

/// What another host has to know to go on with this, once a call has [returned](Output::so_far). It can be
/// another version, so this may only grow.
#[derive(Serialize, Deserialize)]
pub struct Packed {
    cleaner: Cleaner,
    excerpt: Excerpt,
    recent: String,
    silence: Duration,
    file: PackedFile,
    /// If something is hidden, see [`Mask::going_on`].
    #[serde(default)]
    hides: Option<Vec<u8>>,
}

pub struct Collected {
    pub text: String,
    /// The file with everything, if the text doesn't have it, or if somebody may still want it.
    pub file: Option<PathBuf>,
}

impl Collected {
    /// Everything, unless that's too much to read.
    pub fn whole(&self) -> Option<Cow<'_, str>> {
        const MOST: u64 = 16 << 20;
        let Some(file) = &self.file else {
            return Some(Cow::Borrowed(&self.text));
        };
        let size = fs::metadata(file).ok()?.len();
        let bytes = (size <= MOST).then(|| fs::read(file))?;
        Some(Cow::Owned(plain(&bytes.ok()?)))
    }
}

impl Output {
    pub fn new(file: PathBuf, show: Arc<dyn Fn(&str) + Send + Sync>, hidden: &Hidden) -> Self {
        Self {
            hidden: HiddenStream::new(hidden.clone()),
            mask: Mask::default(),
            cleaner: Cleaner::default(),
            excerpt: Excerpt::default(),
            file: Saved::new(file, LARGEST_FILE),
            show,
            unseen: String::new(),
            shown: None,
            recent: String::new(),
            last: Instant::now(),
        }
    }

    /// From now on, nobody sees what this hides, and it isn't in the file either.
    pub fn hiding(self, mask: Mask) -> Self {
        Self { mask, ..self }
    }

    pub fn pack(&mut self) -> Packed {
        self.show_rest(false);
        Packed {
            hides: self.mask.held(),
            cleaner: self.cleaner.clone(),
            excerpt: self.excerpt.clone(),
            recent: self.recent.clone(),
            silence: self.silence(),
            file: self.file.pack(),
        }
    }

    pub fn unpack(packed: Packed, hidden: &Hidden) -> Self {
        let now = Instant::now();
        Self {
            hidden: HiddenStream::new(hidden.clone()),
            mask: packed.hides.map(Mask::going_on).unwrap_or_default(),
            cleaner: packed.cleaner,
            excerpt: packed.excerpt,
            file: Saved::unpack(packed.file),
            show: Arc::new(|_| {}),
            unseen: String::new(),
            shown: None,
            recent: packed.recent,
            last: now.checked_sub(packed.silence).unwrap_or(now),
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.last = Instant::now();
        let bytes = self.hidden.push(bytes);
        self.pass_on(&bytes, false);
    }

    /// What looks like the beginning of a key isn't one if nothing comes after it.
    fn show_rest(&mut self, is_end: bool) {
        let rest = self.hidden.end();
        self.pass_on(&rest, is_end);
    }

    fn pass_on(&mut self, bytes: &[u8], is_end: bool) {
        let bytes = self.mask.hide(bytes, is_end);
        self.take(&bytes);
    }

    fn take(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.file.write(bytes);
        let start = self.unseen.len();
        self.cleaner.push(bytes, &mut self.unseen);
        self.excerpt.push(&self.unseen[start..]);
        self.recent.push_str(&self.unseen[start..]);
        if self.recent.len() > 2 * RECENT {
            keep_end(&mut self.recent, RECENT);
        }
        if self
            .shown
            .is_none_or(|shown| shown.elapsed() >= LIVE_INTERVAL)
        {
            self.show();
        } else if self.unseen.len() > 2 * LIVE_AMOUNT {
            let cut = self
                .unseen
                .ceil_char_boundary(self.unseen.len() - LIVE_AMOUNT);
            self.unseen.replace_range(..cut, "[...]\n");
        }
    }

    /// Shows the user what's still missing.
    pub fn show(&mut self) {
        if !self.unseen.is_empty() {
            // A progress bar that starts its line again gets a new line instead.
            (self.show)(&self.unseen.replace('\r', "\n"));
            self.unseen.clear();
            self.shown = Some(Instant::now());
        }
    }

    /// Whether there's a key of the user in this text.
    pub fn hides(&self, text: &str) -> bool {
        self.hidden.hides(text)
    }

    /// How long the command has been silent.
    pub fn silence(&self) -> Duration {
        self.last.elapsed()
    }

    /// The same. `None` if it has never said anything.
    pub fn last_came(&self) -> Option<Duration> {
        (!self.recent.is_empty()).then(|| self.silence())
    }

    /// The latest of it, up to [`RECENT`] bytes. A progress bar that starts its line again gets a new
    /// line instead.
    pub fn latest(&self, most: usize) -> String {
        let mut latest = self.recent.clone();
        keep_end(&mut latest, most);
        latest.replace('\r', "\n")
    }

    /// Where all of it is, in words, if it's [kept](Self::so_far).
    pub fn place(&self) -> String {
        self.file.place()
    }

    pub fn file(&self) -> &Path {
        &self.file.path
    }

    /// What there is until now. The command goes on, and [`Self::finish`] returns the end of what comes
    /// later. From now on, everything stays in the file, and only whoever [looks](Self::latest) sees
    /// what's new.
    pub fn so_far(&mut self) -> Collected {
        self.file.keep();
        let so_far = self.collect(Excerpt::new(0, LAST));
        self.show = Arc::new(|_| {});
        so_far
    }

    pub fn finish(&mut self) -> Collected {
        self.show_rest(true);
        self.collect(Excerpt::default())
    }

    fn collect(&mut self, next: Excerpt) -> Collected {
        self.show();
        let (mut text, left_out, tail) = mem::replace(&mut self.excerpt, next).finish();
        let hidden = mem::take(&mut self.cleaner.hidden);
        let amount = match left_out {
            Some(LeftOut { lines: 0, bytes }) => format!("{bytes} characters"),
            Some(LeftOut { lines: 1, bytes }) => format!("1 line, {bytes} characters"),
            Some(LeftOut { lines, bytes }) => format!("{lines} lines, {bytes} characters"),
            None if hidden > LONGEST_MESSAGE => format!("{hidden} characters for a terminal"),
            None => {
                self.file.remove();
                let file = self.file.path();
                return Collected { text, file };
            }
        };
        let is_cut = left_out.is_some() || !text.ends_with('\n');
        if is_cut && !text.is_empty() {
            text.push('\n');
        }
        text += &match self.file.is_kept {
            // Whoever reads this gets to know that anyway.
            true => format!("[... {amount} left out ...]\n"),
            false => format!("[... {amount} left out. {} ...]\n", self.file.describe()),
        };
        let file = self.file.path();
        text += &tail;
        Collected { text, file }
    }
}

/// Cuts a text off at the front. Better a whole line, if one starts nearby.
fn keep_end(text: &mut String, most: usize) {
    if text.len() > most {
        let start = text.ceil_char_boundary(text.len() - most);
        let line = text[start..].find('\n').filter(|end| *end < most / 10);
        text.drain(..line.map_or(start, |end| start + end + 1));
    }
}

/// All of a short output, as somebody would see it in a terminal in the end.
pub fn plain(bytes: &[u8]) -> String {
    let mut text = String::new();
    Cleaner::default().push(bytes, &mut text);
    let lines = text.split('\n').map(|line| {
        let mut parts = line.rsplit('\r');
        parts.find(|part| !part.is_empty()).unwrap_or_default()
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Keeps everything in a file from the first byte on, so that something is left if this process
/// dies while a command runs.
struct Saved {
    /// Has the beginning.
    path: PathBuf,
    /// How large a file may get.
    largest: u64,
    /// The one that's written to.
    file: Option<File>,
    /// How much is in there.
    written: u64,
    /// The beginning is complete, so what comes now goes into other files.
    is_full: bool,
    /// Even if nothing is missing in what somebody gets.
    is_kept: bool,
    problem: Option<io::Error>,
}

/// See [`Packed`].
#[derive(Serialize, Deserialize)]
struct PackedFile {
    path: PathBuf,
    largest: u64,
    written: u64,
    is_full: bool,
    #[serde(default)]
    problem: Option<String>,
}

impl Saved {
    fn new(path: PathBuf, largest: u64) -> Self {
        Self {
            path,
            largest,
            file: None,
            written: 0,
            is_full: false,
            is_kept: false,
            problem: None,
        }
    }

    fn pack(&self) -> PackedFile {
        PackedFile {
            path: self.path.clone(),
            largest: self.largest,
            written: self.written,
            is_full: self.is_full,
            problem: self.problem.as_ref().map(ToString::to_string),
        }
    }

    fn unpack(packed: PackedFile) -> Self {
        let mut saved = Self {
            written: packed.written.min(packed.largest),
            is_full: packed.is_full,
            is_kept: true,
            problem: packed.problem.map(io::Error::other),
            ..Self::new(packed.path, packed.largest)
        };
        if saved.problem.is_none() {
            let current = match saved.is_full {
                true => saved.other("latest"),
                false => saved.path.clone(),
            };
            match File::options().append(true).open(current) {
                Ok(file) => saved.file = Some(file),
                Err(problem) => saved.problem = Some(problem),
            }
        }
        saved
    }

    /// From now on, there's a file, also if the command hasn't written anything yet.
    fn keep(&mut self) {
        self.is_kept = true;
        self.write(b"");
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.problem.is_none()
            && let Err(problem) = self.try_write(bytes)
        {
            self.problem = Some(problem);
        }
    }

    fn try_write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        loop {
            let file = match &mut self.file {
                Some(file) => file,
                None => {
                    if let Some(folder) = self.path.parent() {
                        fs::create_dir_all(folder)?;
                    }
                    self.file.insert(File::create(&self.path)?)
                }
            };
            let room = usize::try_from(self.largest - self.written).unwrap_or(usize::MAX);
            let (now, later) = bytes.split_at(bytes.len().min(room));
            file.write_all(now)?;
            self.written += now.len() as u64;
            if later.is_empty() {
                return Ok(());
            }
            self.start_another()?;
            bytes = later;
        }
    }

    fn start_another(&mut self) -> io::Result<()> {
        let latest = self.other("latest");
        if self.is_full {
            self.file = None;
            // If that isn't possible, because somebody has it open, it just starts over.
            let _ = fs::rename(&latest, self.other("before"));
        } else if let Some(file) = &mut self.file {
            // Whoever only looks at the end of this one would think that nothing happens any more.
            let more = format!(
                "\n[This file is full. The latest is in {}]\n",
                latest.display()
            );
            file.write_all(more.as_bytes())?;
        }
        self.is_full = true;
        self.file = Some(File::create(&latest)?);
        self.written = 0;
        Ok(())
    }

    fn other(&self, name: &str) -> PathBuf {
        let first = self.path.file_stem().unwrap_or_default().display();
        self.path.with_file_name(format!("{first}-{name}.txt"))
    }

    fn describe(&self) -> String {
        match &self.problem {
            Some(problem) => format!("Saving the full output failed: {problem}"),
            None => format!("Full output: {}", self.files()),
        }
    }

    fn place(&self) -> String {
        match &self.problem {
            Some(problem) => format!("Saving its output failed: {problem}"),
            None => format!("Its output: {}", self.files()),
        }
    }

    fn files(&self) -> String {
        let first = self.path.display();
        if !self.is_full {
            return first.to_string();
        }
        let mut files = format!(
            "{first} (the first {} MB), {} (the latest)",
            self.largest >> 20,
            self.other("latest").display()
        );
        let before = self.other("before");
        if before.is_file() {
            files += &format!(", {} (before that)", before.display());
        }
        files
    }

    fn path(&self) -> Option<PathBuf> {
        (self.problem.is_none() && self.file.is_some()).then(|| self.path.clone())
    }

    fn remove(&mut self) {
        if !self.is_kept && self.file.take().is_some() {
            // If it stays, it only takes up space until the session is deleted.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Where the output of a call goes while it runs. The file stays if the model didn't get all of
/// it, or if this process died before the call ended.
pub fn file(scratch: &Path, execution: impl std::fmt::Display) -> PathBuf {
    scratch.join(format!("{execution}.txt"))
}

/// Makes text out of what programs write for a terminal: no colours, no control characters, and
/// every line ends with `\n`. A `\r` in the result means that the line starts again from the
/// beginning, as progress bars do.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Cleaner {
    /// The first bytes of a character whose rest hasn't arrived.
    partial: Vec<u8>,
    state: Place,
    /// How long all messages were together.
    hidden: usize,
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Place {
    #[default]
    Text,
    /// After a `\r`.
    Return,
    /// After an escape character.
    Escape,
    /// In a sequence such as `ESC [ 31 m`.
    Sequence,
    /// In a longer one that carries text, such as a window title.
    Message,
    /// Possibly at its end.
    MessageEscape,
}

impl Cleaner {
    fn push(&mut self, bytes: &[u8], text: &mut String) {
        let joined;
        let mut rest = if self.partial.is_empty() {
            bytes
        } else {
            self.partial.extend_from_slice(bytes);
            joined = mem::take(&mut self.partial);
            &joined
        };
        while !rest.is_empty() {
            let (valid, invalid) = match std::str::from_utf8(rest) {
                Ok(valid) => (valid, None),
                Err(error) => {
                    let (valid, _) = rest.split_at(error.valid_up_to());
                    let length = error.error_len();
                    (str::from_utf8(valid).unwrap_or_default(), Some(length))
                }
            };
            self.clean(valid, text);
            rest = &rest[valid.len()..];
            match invalid {
                None => {}
                // The character may continue in the next piece.
                Some(None) => {
                    self.partial = rest.to_vec();
                    return;
                }
                Some(Some(length)) => {
                    self.clean("\u{fffd}", text);
                    rest = &rest[length..];
                }
            }
        }
    }

    fn clean(&mut self, mut piece: &str, text: &mut String) {
        while let Some(first) = piece.chars().next() {
            if self.state == Place::Text {
                // Nearly all output is plain, so take as much as possible at once.
                let plain = piece
                    .bytes()
                    .position(|byte| (byte < b' ' && byte != b'\n' && byte != b'\t') || byte == 127)
                    .unwrap_or(piece.len());
                text.push_str(&piece[..plain]);
                piece = &piece[plain..];
                let mut rest = piece.chars();
                match rest.next() {
                    Some('\r') => self.state = Place::Return,
                    Some('\x1b') => self.state = Place::Escape,
                    _ => {}
                }
                piece = rest.as_str();
                continue;
            }
            if self.state == Place::Return {
                self.state = Place::Text;
                if first != '\n' && first != '\r' {
                    text.push('\r');
                }
                continue;
            }
            if first == '\n' {
                // No sequence goes on in the next line, so this one was never finished.
                self.state = Place::Text;
                continue;
            }
            self.hidden += usize::from(self.state == Place::Message);
            self.state = match (self.state, first) {
                (Place::Escape, '[') => Place::Sequence,
                (Place::Escape, ']' | 'P' | 'X' | '^' | '_') => Place::Message,
                // Two characters in all, or three for sequences such as `ESC ( B`.
                (Place::Escape, ' '..='/') => Place::Escape,
                (Place::Sequence, ' '..='?') => Place::Sequence,
                (Place::Message, '\x1b') => Place::MessageEscape,
                (Place::Message, '\x07') => Place::Text,
                (Place::Message, _) => Place::Message,
                _ => Place::Text,
            };
            piece = &piece[first.len_utf8()..];
        }
    }
}

/// The beginning and the end of a text of any length.
#[derive(Clone, Serialize, Deserialize)]
struct Excerpt {
    /// How much there's room for at the beginning, and at the end.
    most: (usize, usize),
    head: String,
    tail: String,
    /// The current line, because a `\r` can still take it back.
    line: String,
    starts_again: bool,
    left_out: LeftOut,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct LeftOut {
    lines: usize,
    bytes: usize,
}

impl LeftOut {
    fn add(&mut self, text: &str) {
        self.bytes += text.len();
        self.lines += text.bytes().filter(|byte| *byte == b'\n').count();
    }
}

impl Default for Excerpt {
    fn default() -> Self {
        Self::new(HALF, HALF)
    }
}

impl Excerpt {
    fn new(head: usize, tail: usize) -> Self {
        Self {
            most: (head, tail),
            head: String::new(),
            tail: String::new(),
            line: String::new(),
            starts_again: false,
            left_out: LeftOut::default(),
        }
    }

    fn push(&mut self, text: &str) {
        for piece in text.split_inclusive(['\n', '\r']) {
            let (content, end) = match piece.as_bytes().last() {
                Some(b'\n') => (&piece[..piece.len() - 1], Some('\n')),
                Some(b'\r') => (&piece[..piece.len() - 1], Some('\r')),
                _ => (piece, None),
            };
            if self.starts_again && !content.is_empty() {
                self.line.clear();
                self.starts_again = false;
            }
            self.line.push_str(content);
            match end {
                Some('\r') => self.starts_again = true,
                Some(_) => {
                    self.line.push('\n');
                    self.starts_again = false;
                    self.keep_line();
                }
                None if self.line.len() > HALF => self.keep_line(),
                None => {}
            }
        }
    }

    fn keep_line(&mut self) {
        let mut line = self.line.as_str();
        if self.tail.is_empty() {
            let room = line.floor_char_boundary(self.most.0 - self.head.len());
            self.head.push_str(&line[..room]);
            line = &line[room..];
        }
        self.tail.push_str(line);
        self.line.clear();
        if self.tail.len() > 4 * self.most.1 {
            self.shorten_tail();
        }
    }

    fn shorten_tail(&mut self) {
        let cut = self
            .tail
            .ceil_char_boundary(self.tail.len().saturating_sub(self.most.1));
        self.left_out.add(&self.tail[..cut]);
        self.tail.drain(..cut);
    }

    /// Returns everything, or the head, how much is missing, and the tail.
    fn finish(mut self) -> (String, Option<LeftOut>, String) {
        self.keep_line();
        let (head, tail) = self.most;
        if self.left_out.bytes == 0 && self.head.len() + self.tail.len() <= head + tail {
            self.head.push_str(&self.tail);
            return (self.head, None, String::new());
        }
        self.shorten_tail();
        // Whole lines are easier to read, unless that costs too much.
        if let Some(end) = self.head.rfind('\n').filter(|end| *end > head / 4 * 3) {
            self.left_out.add(&self.head[end + 1..]);
            self.head.truncate(end);
        }
        if let Some(end) = self.tail.find('\n').filter(|end| *end < tail / 4) {
            self.left_out.add(&self.tail[..=end]);
            self.tail.drain(..=end);
        }
        (self.head, Some(self.left_out), self.tail)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::hidden::INSTEAD;

    fn clean(pieces: &[&[u8]]) -> String {
        let mut cleaner = Cleaner::default();
        let mut text = String::new();
        for piece in pieces {
            cleaner.push(piece, &mut text);
        }
        text
    }

    fn excerpt(text: &str) -> (String, Option<LeftOut>, String) {
        let mut excerpt = Excerpt::default();
        excerpt.push(text);
        excerpt.finish()
    }

    /// Not even while another host goes on with it.
    #[test]
    fn what_is_hidden_isnt_in_the_file_either() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("1.txt");
        let new =
            |hidden| Output::new(file.clone(), Arc::new(|_| {}), hidden).hiding(Mask::of_user());
        let next = |mut output: Output, hidden| {
            let packed = serde_json::to_string(&output.pack()).unwrap();
            Output::unpack(serde_json::from_str(&packed).unwrap(), hidden)
        };
        let nothing = Hidden::default();
        let mut output = new(&nothing);
        output.push(b"one made-up-0123456789 KEY=made-up-0123");
        assert_eq!(output.so_far().text, "one [hidden by Sepulkit] KEY=");
        let mut output = next(output, &nothing);
        output.push(b"456789 and made-up");
        assert_eq!(output.finish().text, "[hidden by Sepulkit] and made-up");
        let all = "one [hidden by Sepulkit] KEY=[hidden by Sepulkit] and made-up";
        assert_eq!(fs::read_to_string(&file).unwrap(), all);

        // One of the variables is a part of a key. What's left of the key then would be too short to recognise.
        fs::remove_file(&file).unwrap();
        let hidden = Hidden::default();
        hidden.add("sk-ant-made-up-0123456789-q7Zr0mXw4TbN");
        let mut output = new(&hidden);
        output.push(b"1: sk-ant-made-up-0123456789-q7Zr0mXw4TbN\n");
        // And the next host comes in the middle of it.
        output.push(b"2: sk-ant-made-up-0123456");
        assert_eq!(output.so_far().text, format!("1: {INSTEAD}\n2: "));
        let mut output = next(output, &hidden);
        output.push(b"789-q7Zr0mXw4TbN!");
        assert_eq!(output.finish().text, format!("{INSTEAD}{INSTEAD}!"));
        let all = format!("1: {INSTEAD}\n2: {INSTEAD}{INSTEAD}!");
        assert_eq!(fs::read_to_string(file).unwrap(), all);
    }

    #[test]
    fn colours_and_control_characters_go_away() {
        assert_eq!(clean(&[b"\x1b[31;1mred\x1b[0m \x1b]0;title\x07x"]), "red x");
        assert_eq!(
            clean(&[b"\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\"]),
            "link"
        );
        assert_eq!(
            clean(&[b"a\x1b(B\x08b\x00c\td\r\ne\r\r\nf"]),
            "abc\td\ne\nf"
        );
        assert_eq!(clean(&[b"a\x1b", b"[3", b"1mb\r", b"\nc"]), "ab\nc");
        assert_eq!(
            clean(&[b"a\x1b]0;b", b"c\nd\x1b[3\ne\x1b\nf"]),
            "a\nd\ne\nf"
        );
    }

    #[test]
    fn characters_survive_being_split() {
        let text = "grüß 日本 😀";
        for at in 0..text.len() {
            let (left, right) = text.as_bytes().split_at(at);
            assert_eq!(clean(&[left, right]), text);
        }
        assert_eq!(clean(&[b"a\xffb\xe6\x97", b"c"]), "a\u{fffd}b\u{fffd}c");
    }

    #[test]
    fn a_progress_bar_leaves_only_its_last_state() {
        let mut out = Excerpt::default();
        for piece in ["start\n 1%", "\r 50%\r", "100%\ndone", "\r"] {
            out.push(piece);
        }
        assert_eq!(out.finish().0, "start\n100%\ndone");
    }

    #[test]
    fn short_output_stays_complete() {
        let text = "x\n".repeat(HALF);
        assert_eq!(excerpt(&text).0, text);
        assert!(excerpt(&text).1.is_none());
    }

    #[test]
    fn long_output_loses_its_middle() {
        let text: String = (0..100_000).map(|line| format!("line {line}\n")).collect();
        let (head, left_out, tail) = excerpt(&text);
        let left_out = left_out.unwrap();
        assert!(head.starts_with("line 0\n") && tail.ends_with("line 99999\n"));
        assert!(head.len() <= HALF && tail.len() <= HALF);
        assert!(head.len() + tail.len() > HALF * 2 - 100);
        // Nothing is counted twice or forgotten. The line break after the head isn't counted.
        assert_eq!(head.len() + 1 + left_out.bytes + tail.len(), text.len());
        assert_eq!(
            head.lines().count() + left_out.lines + tail.lines().count(),
            100_000
        );
        let next = format!("line {}\n", head.lines().count() + left_out.lines);
        assert!(tail.starts_with(&next));
    }

    #[test]
    fn one_endless_line_is_cut_too() {
        let text = "ü".repeat(1_000_000);
        let (head, left_out, tail) = excerpt(&text);
        assert_eq!(left_out.unwrap().lines, 0);
        assert_eq!(
            head.len() + left_out.unwrap().bytes + tail.len(),
            text.len()
        );
        assert_eq!((head.len(), tail.len()), (HALF, HALF));
    }

    #[test]
    fn the_file_only_stays_if_something_is_missing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new").join("out.txt");
        let shown = Arc::new(Mutex::new(String::new()));
        let new = || {
            let shown = Arc::clone(&shown);
            let show = move |text: &str| shown.lock().unwrap().push_str(text);
            Output::new(path.clone(), Arc::new(show), &Hidden::default())
        };

        let mut output = new();
        output.push(b"short\r\n");
        assert_eq!(fs::read(&path).unwrap(), b"short\r\n", "it's there at once");
        let short = output.finish();
        assert_eq!((short.text.as_str(), short.file), ("short\n", None));
        assert!(!path.exists());
        assert_eq!(*shown.lock().unwrap(), "short\n");

        // It could be anything.
        let mut output = new();
        output.push(b"a\x1b]");
        output.push(&b"b".repeat(5_000));
        let odd = output.finish();
        assert!(
            odd.text.starts_with("a\n[... 5000 characters"),
            "{}",
            odd.text
        );
        assert!(odd.file.is_some() && path.exists());

        let mut output = new();
        let long = b"\x1b[31mcolour\x1b[0m\r\n".repeat(10_000);
        output.push(&long);
        let collected = output.finish();
        assert_eq!(collected.file.as_deref(), Some(path.as_path()));
        assert!(collected.text.contains("left out. Full output: "));
        assert_eq!(fs::read(&path).unwrap(), long);
    }

    #[test]
    fn what_comes_later_is_told_apart() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("out.txt");
        let new = || Output::new(path.clone(), Arc::new(|_| {}), &Hidden::default());

        // Somebody may look for the file before there's anything in it.
        let mut output = new();
        assert_eq!(output.so_far().text, "");
        assert_eq!(fs::read(&path).unwrap(), b"");
        assert_eq!(output.place(), format!("Its output: {}", path.display()));
        output.push(b"later\n");
        let later = output.finish();
        assert_eq!(later.text, "later\n");
        assert_eq!(later.file.as_deref(), Some(path.as_path()));
        assert_eq!(output.latest(RECENT), "later\n");

        // Of the rest, the end is enough.
        let mut output = new();
        output.push("early\n".repeat(10_000).as_bytes());
        let early = output.so_far().text;
        assert!(early.len() > HALF && early.contains(" left out ...]\nearly\n"));
        output.push(format!("{}the end\n", "later\n".repeat(10_000)).as_bytes());
        let later = output.finish().text;
        assert!(later.starts_with("[... ") && later.len() < LAST + 100);
        assert!(later.ends_with("later\nthe end\n") && !later.contains("early"));
        let recent = output.latest(RECENT);
        assert!(recent.len() <= RECENT && recent.starts_with("later\n"));
        assert!(recent.ends_with("later\nthe end\n"));
        let everything = fs::read_to_string(&path).unwrap();
        assert_eq!(everything.lines().count(), 20_001);
    }

    #[test]
    fn a_file_that_would_get_too_large_keeps_its_beginning_and_the_end() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("out.txt");
        let mut saved = Saved::new(path.clone(), 1_000);
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        for number in 0..500 {
            saved.write(format!("line {number:03}\n").as_bytes());
        }
        let (latest, before) = (saved.other("latest"), saved.other("before"));
        let first = read(&path);
        assert!(first.starts_with("line 000\n") && first.len() < 1_200);
        let more = format!(
            "\n[This file is full. The latest is in {}]\n",
            latest.display()
        );
        assert!(first.ends_with(&more), "{first}");
        let end = read(&before) + &read(&latest);
        assert!(end.len() >= 1_000 && end.ends_with("line 498\nline 499\n"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
        let place = saved.place();
        for file in [&path, &latest, &before] {
            assert!(place.contains(&file.display().to_string()), "{place}");
        }
    }

    /// Wherever it's interrupted, nothing gets lost or comes twice.
    #[test]
    fn another_host_goes_on_with_it() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("out.txt");
        let early = "early é \x1b[31mred\x1b[0m\r\n 1%\r 50%\r".as_bytes();
        let later = "100%\n\x1b]0;title\x07later 日本\n".as_bytes();
        let whole = [early, later].concat();
        let mut expected = None;
        for at in 0..whole.len() {
            let mut output = Output::new(path.clone(), Arc::new(|_| {}), &Hidden::default());
            output.push(b"first\n");
            assert_eq!(output.so_far().text, "first\n");
            output.push(&whole[..at]);
            output.show();
            let packed = serde_json::to_vec(&output.pack()).unwrap();
            let mut output =
                Output::unpack(serde_json::from_slice(&packed).unwrap(), &Hidden::default());
            output.push(&whole[at..]);
            let latest = output.latest(RECENT);
            let end = (output.finish().text, latest);
            assert_eq!(*expected.get_or_insert(end.clone()), end, "at {at}");
            assert_eq!(fs::read(&path).unwrap(), [b"first\n", &*whole].concat());
        }
        let (rest, latest) = expected.unwrap();
        assert_eq!(rest, "early é red\n100%\nlater 日本\n");
        assert_eq!(latest, "first\nearly é red\n 1%\n 50%\n100%\nlater 日本\n");
    }

    #[test]
    fn a_full_file_stays_full_for_the_next_host() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("out.txt");
        let mut saved = Saved::new(path.clone(), 1_000);
        saved.keep();
        for number in 0..500 {
            saved.write(format!("line {number:03}\n").as_bytes());
            let packed = serde_json::to_vec(&saved.pack()).unwrap();
            saved = Saved::unpack(serde_json::from_slice(&packed).unwrap());
        }
        assert!(saved.problem.is_none());
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        let end = read(&saved.other("before")) + &read(&saved.other("latest"));
        assert!(read(&path).starts_with("line 000\n"));
        assert!(end.len() >= 1_000 && end.ends_with("line 498\nline 499\n"));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);

        // Somebody has deleted all of it. The command goes on, and the agent hears that.
        let packed = saved.pack();
        drop(saved);
        fs::remove_dir_all(folder.path()).unwrap();
        let mut saved = Saved::unpack(packed);
        saved.write(b"more");
        assert!(saved.place().starts_with("Saving its output failed: "));
    }

    /// The command goes on, and the agent hears that.
    #[test]
    fn a_full_disk_stops_nothing() {
        let folder = tempfile::tempdir().unwrap();
        // This looks like one: a file is where the folder should be.
        fs::write(folder.path().join("a"), "").unwrap();
        let path = folder.path().join("a").join("out.txt");
        let mut output = Output::new(path, Arc::new(|_| {}), &Hidden::default());
        output.push(b"first\n");
        let so_far = output.so_far();
        assert_eq!((so_far.text.as_str(), so_far.file), ("first\n", None));
        assert!(output.place().starts_with("Saving its output failed: "));
        output.push(b"second\n");
        assert_eq!(output.finish().text, "second\n");
    }
}
