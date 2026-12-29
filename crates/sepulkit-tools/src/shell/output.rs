//! What becomes of the output of a command: text for the model, which is limited, text for the
//! user while the command runs, and a file with everything.

use std::{
    fs::{self, File},
    io::{self, Write},
    mem,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How many bytes the model gets from the beginning, and the same number from the end.
///
/// These are bytes and not characters, because that's closer to the number of tokens.
const HALF: usize = 12_000;

/// A message for a terminal, such as a title or a link, is hardly ever longer than this. If more is
/// taken for one, it may just as well be a file with odd bytes in it.
const LONGEST_MESSAGE: usize = 2_000;

/// Nobody reads more than this, and a command that never stops writing would fill the disk.
const LARGEST_FILE: u64 = 100 << 20;

/// How often the user gets new output. More often only costs time.
const LIVE_INTERVAL: Duration = Duration::from_millis(50);
/// If more than this comes in between, the user only gets the end of it.
const LIVE_AMOUNT: usize = 32 * 1024;

pub struct Output<'a> {
    cleaner: Cleaner,
    excerpt: Excerpt,
    file: Saved,
    show: &'a dyn Fn(&str),
    unseen: String,
    shown: Option<Instant>,
}

pub struct Collected {
    pub text: String,
    /// The file with everything, if the text doesn't have it.
    pub file: Option<PathBuf>,
}

impl<'a> Output<'a> {
    pub fn new(file: PathBuf, show: &'a dyn Fn(&str)) -> Self {
        Self {
            cleaner: Cleaner::default(),
            excerpt: Excerpt::default(),
            file: Saved::new(file),
            show,
            unseen: String::new(),
            shown: None,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.file.write(bytes);
        let start = self.unseen.len();
        self.cleaner.push(bytes, &mut self.unseen);
        self.excerpt.push(&self.unseen[start..]);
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

    pub fn finish(mut self) -> Collected {
        self.show();
        let (mut head, left_out, tail) = self.excerpt.finish();
        let hidden = self.cleaner.hidden;
        if left_out.is_none() && hidden > LONGEST_MESSAGE {
            if !head.is_empty() && !head.ends_with('\n') {
                head.push('\n');
            }
            let place = self.file.describe();
            head.push_str(&format!(
                "[... {hidden} characters for a terminal left out. {place} ...]\n"
            ));
            return Collected {
                text: head,
                file: self.file.path(),
            };
        }
        let Some(LeftOut { lines, bytes }) = left_out else {
            self.file.remove();
            return Collected {
                text: head,
                file: None,
            };
        };
        let amount = match lines {
            0 => format!("{bytes} characters"),
            1 => format!("1 line, {bytes} characters"),
            _ => format!("{lines} lines, {bytes} characters"),
        };
        let place = self.file.describe();
        Collected {
            text: format!("{head}\n[... {amount} left out. {place} ...]\n{tail}"),
            file: self.file.path(),
        }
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
    path: PathBuf,
    file: Option<File>,
    written: u64,
    problem: Option<io::Error>,
}

impl Saved {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            written: 0,
            problem: None,
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        if self.problem.is_some() || self.written >= LARGEST_FILE {
            return;
        }
        if let Err(problem) = self.try_write(bytes) {
            self.problem = Some(problem);
        }
    }

    fn try_write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let file = match &mut self.file {
            Some(file) => file,
            None => {
                if let Some(folder) = self.path.parent() {
                    fs::create_dir_all(folder)?;
                }
                self.file.insert(File::create(&self.path)?)
            }
        };
        file.write_all(bytes)?;
        self.written += bytes.len() as u64;
        Ok(())
    }

    fn describe(&self) -> String {
        let path = self.path.display();
        match &self.problem {
            Some(problem) => format!("Saving the full output failed: {problem}"),
            None if self.written >= LARGEST_FILE => {
                format!("The first {} MB are in {path}", LARGEST_FILE >> 20)
            }
            None => format!("Full output: {path}"),
        }
    }

    fn path(&self) -> Option<PathBuf> {
        (self.problem.is_none() && self.file.is_some()).then(|| self.path.clone())
    }

    fn remove(&mut self) {
        if self.file.take().is_some() {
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
#[derive(Default)]
struct Cleaner {
    /// The first bytes of a character whose rest hasn't arrived.
    partial: Vec<u8>,
    state: Place,
    /// How long all messages were together.
    hidden: usize,
}

#[derive(Clone, Copy, Default, PartialEq)]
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
#[derive(Default)]
struct Excerpt {
    head: String,
    tail: String,
    /// The current line, because a `\r` can still take it back.
    line: String,
    starts_again: bool,
    left_out: LeftOut,
}

#[derive(Clone, Copy, Default)]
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

impl Excerpt {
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
            let room = line.floor_char_boundary(HALF - self.head.len());
            self.head.push_str(&line[..room]);
            line = &line[room..];
        }
        self.tail.push_str(line);
        self.line.clear();
        if self.tail.len() > 4 * HALF {
            self.shorten_tail();
        }
    }

    fn shorten_tail(&mut self) {
        let cut = self
            .tail
            .ceil_char_boundary(self.tail.len().saturating_sub(HALF));
        self.left_out.add(&self.tail[..cut]);
        self.tail.drain(..cut);
    }

    /// Returns everything, or the head, how much is missing, and the tail.
    fn finish(mut self) -> (String, Option<LeftOut>, String) {
        self.keep_line();
        if self.left_out.bytes == 0 && self.head.len() + self.tail.len() <= 2 * HALF {
            self.head.push_str(&self.tail);
            return (self.head, None, String::new());
        }
        self.shorten_tail();
        // Whole lines are easier to read, unless that costs too much.
        if let Some(end) = self.head.rfind('\n').filter(|end| *end > HALF / 4 * 3) {
            self.left_out.add(&self.head[end + 1..]);
            self.head.truncate(end);
        }
        if let Some(end) = self.tail.find('\n').filter(|end| *end < HALF / 4) {
            self.left_out.add(&self.tail[..=end]);
            self.tail.drain(..=end);
        }
        (self.head, Some(self.left_out), self.tail)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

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
        let shown = RefCell::new(String::new());
        let show = |text: &str| shown.borrow_mut().push_str(text);

        let mut output = Output::new(path.clone(), &show);
        output.push(b"short\r\n");
        assert_eq!(fs::read(&path).unwrap(), b"short\r\n", "it's there at once");
        let short = output.finish();
        assert_eq!((short.text.as_str(), short.file), ("short\n", None));
        assert!(!path.exists());
        assert_eq!(shown.take(), "short\n");

        // It could be anything.
        let mut output = Output::new(path.clone(), &show);
        output.push(b"a\x1b]");
        output.push(&b"b".repeat(5_000));
        let odd = output.finish();
        assert!(
            odd.text.starts_with("a\n[... 5000 characters"),
            "{}",
            odd.text
        );
        assert!(odd.file.is_some() && path.exists());

        let mut output = Output::new(path.clone(), &show);
        let long = b"\x1b[31mcolour\x1b[0m\r\n".repeat(10_000);
        output.push(&long);
        let collected = output.finish();
        assert_eq!(collected.file.as_deref(), Some(path.as_path()));
        assert!(collected.text.contains("left out. Full output: "));
        assert_eq!(fs::read(&path).unwrap(), long);
    }
}
