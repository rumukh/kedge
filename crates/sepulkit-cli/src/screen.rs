//! Where text goes: to a script, to a page, or above the line that the user is writing.

use std::{
    borrow::Cow,
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    mem, process,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{Sender, channel},
    },
    thread,
};

use rustyline::{
    ColorMode, ExternalPrinter, Helper,
    completion::Completer,
    highlight::{CmdKind, Highlighter},
    hint::Hinter,
    validate::Validator,
};
pub use sepulkit_link::text::clean;
use sepulkit_link::{remote::invitation::Squares, text::is_tricky};

use crate::{editor, images::Image, terminal::AsBefore, transcript::Screen};

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const PLAIN: &str = "\x1b[0m";
/// Black on the lightest white.
const DARK_ON_LIGHT: &str = "\x1b[30;107m";

/// Prints to the standard output. A script gets exactly this text, and a person sees it
/// [`clean`].
pub fn print(text: &str) {
    match io::stdout().is_terminal() {
        true => write_out(&clean(text)),
        false => write_out(text),
    }
}

/// Prints JSON. It has its own way to write what would do something to a terminal.
pub fn print_json(json: &str) {
    let mut text = String::with_capacity(json.len() + 1);
    let is_seen = io::stdout().is_terminal();
    for c in json.chars() {
        if is_seen && is_tricky(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(text, "\\u{unit:04x}");
            }
        } else {
            text.push(c);
        }
    }
    text.push('\n');
    write_out(&text);
}

/// Text with our own colours in it.
fn write_out(text: &str) {
    let mut out = anstream::stdout().lock();
    let written = out.write_all(text.as_bytes()).and_then(|()| out.flush());
    let Err(error) = written else { return };
    // If nobody reads the output any more, for example because of `| head`, there's nothing left
    // to do. The agent goes on by itself.
    if error.kind() == io::ErrorKind::BrokenPipe {
        end(0);
    }
    note(&format!("sepulkit: Can't write the output: {error}"));
    end(1);
}

/// Prints a QR code. It's dark on light in every terminal, because many cameras need that. Does nothing
/// if nobody could point a camera at it, and returns whether it's there.
pub fn print_squares(squares: &Squares) -> bool {
    let has_color = anstream::stdout().current_choice() != anstream::ColorChoice::Never;
    let is_seen = has_color && io::stdout().is_terminal();
    if is_seen {
        for line in lines_of(squares) {
            write_out(&format!("  {DARK_ON_LIGHT}{line}{PLAIN}\n"));
        }
    }
    is_seen
}

/// Each character is two squares, one above the other.
fn lines_of(squares: &Squares) -> Vec<String> {
    /// A camera needs some space around it.
    const EDGE: i32 = 2;
    let all = -EDGE..squares.side() + EDGE;
    let line = |y: i32| {
        let both = all
            .clone()
            .map(|x| (squares.is_dark(x, y), squares.is_dark(x, y + 1)));
        both.map(|both| match both {
            (true, true) => '█',
            (true, false) => '▀',
            (false, true) => '▄',
            (false, false) => ' ',
        })
        .collect()
    };
    all.clone().step_by(2).map(line).collect()
}

fn end(code: i32) -> ! {
    drop(AsBefore);
    process::exit(code)
}

/// Prints a line to the standard error output. If nobody sees it, that's fine.
pub fn note(line: &str) {
    write_note(&format!("{}\n", clean(line)));
}

/// In one piece, or a program that joins both of our outputs could put something else between a
/// line and its end.
fn write_note(line: &str) {
    let _ = anstream::stderr().write_all(line.as_bytes());
}

/// For single commands. The model's words go to the standard output, where a script can take
/// them, and everything else to the standard error output.
pub struct Script;

impl Screen for Script {
    fn say(&mut self, piece: &str) {
        print(piece);
    }

    fn note(&mut self, line: &str) {
        // A program that takes out the colours writes what's between them in one piece.
        write_note(&format!("{DIM}{}\n{PLAIN}", clean(line)));
    }

    /// The model's words follow at once. A program that joins both outputs may get those first, and
    /// then this would be in the middle of a sentence.
    fn aside(&mut self, line: &str) {
        if io::stderr().is_terminal() {
            self.note(line);
        }
    }

    /// The user has just written it.
    fn prompt(&mut self, _: &str, _: &str, _: &[Image]) {}
}

/// Everything goes to the standard output, to be read from top to bottom.
pub struct Page {
    /// How many lines of a prompt are shown.
    of_prompts: usize,
}

impl Default for Page {
    /// Long prompts are the user's own, so their start is enough.
    fn default() -> Self {
        Self {
            of_prompts: START_OF_PROMPT,
        }
    }
}

impl Page {
    /// For somebody who wants to read all of it.
    pub fn whole() -> Self {
        Self {
            of_prompts: usize::MAX,
        }
    }
}

const START_OF_PROMPT: usize = 12;

impl Screen for Page {
    fn say(&mut self, piece: &str) {
        print(piece);
    }

    fn note(&mut self, line: &str) {
        write_out(&format!("{DIM}{}{PLAIN}\n", clean(line)));
    }

    fn prompt(&mut self, _: &str, text: &str, images: &[Image]) {
        let prompt = quoted(text, self.of_prompts);
        write_out(&format!("{BOLD}{}{PLAIN}\n", clean(&prompt)));
        images.iter().for_each(|image| self.note(&image.describe()));
        write_out("\n");
    }
}

/// Shows nothing, for JSON.
pub struct Silent;

impl Screen for Silent {
    fn say(&mut self, _: &str) {}
    fn note(&mut self, _: &str) {}
    fn prompt(&mut self, _: &str, _: &str, _: &[Image]) {}
}

/// For talking. Whole lines appear above the line that the user is writing.
pub struct Console {
    above: Option<Above>,
    /// The start of a line that isn't complete yet.
    line: String,
    has_color: bool,
    /// The user has written this prompt a moment ago, so it's still on the screen.
    pub just_written: Option<String>,
}

impl Console {
    /// If nobody writes in a terminal, everything goes to the standard output.
    pub fn new(above: Option<Above>) -> Self {
        let choice = anstream::stdout().current_choice();
        Self {
            has_color: above.is_some() && choice != anstream::ColorChoice::Never,
            above,
            line: String::new(),
            just_written: None,
        }
    }

    fn print(&mut self, style: &str, text: &str) {
        let Some(above) = &self.above else {
            return print(&format!("{text}\n"));
        };
        let text = clean(text);
        above.print(&match self.has_color && !style.is_empty() {
            true => format!("{style}{text}{PLAIN}\n"),
            false => format!("{text}\n"),
        });
    }

    fn end_line(&mut self) {
        if !self.line.is_empty() {
            let line = std::mem::take(&mut self.line);
            self.print("", &line);
        }
    }
}

impl Screen for Console {
    fn say(&mut self, piece: &str) {
        self.just_written = None;
        self.line.push_str(piece);
        if let Some(end) = self.line.rfind('\n') {
            let rest = self.line.split_off(end + 1);
            let mut lines = std::mem::replace(&mut self.line, rest);
            lines.pop();
            self.print("", &lines);
        }
    }

    fn note(&mut self, line: &str) {
        self.just_written = None;
        self.end_line();
        self.print(DIM, line);
    }

    fn prompt(&mut self, turn: &str, text: &str, images: &[Image]) {
        self.end_line();
        if self.just_written.take().as_deref() != Some(turn) {
            self.print(BOLD, &quoted(text, START_OF_PROMPT));
            for image in images {
                self.print(DIM, &image.describe());
            }
        }
    }

    fn whole_question(&self) -> String {
        "/question".into()
    }
}

/// The part of the terminal above the line that the user is writing.
///
/// Only the editor knows where that line is. It can print something above it, but if the user
/// presses Enter at this moment, it keeps the text until the next line, and everything else
/// overtakes it. So it never gets the text. It only gets a call, and then it draws its line again.
/// For that it needs the prompt, and what waits comes along in front of it.
#[derive(Clone)]
pub struct Above {
    waiting: Arc<Mutex<Waiting>>,
    calls: Sender<()>,
}

#[derive(Default)]
struct Waiting {
    text: String,
    /// The user is writing. Otherwise, everything can go straight to the terminal.
    is_writing: bool,
}

/// A line up, and down again. The editor would add a line break to nothing at all.
const NOTHING: &str = "\x1b[A\n";

impl Above {
    pub fn new(mut printer: impl ExternalPrinter + Send + 'static) -> Self {
        let (calls, received) = channel();
        // The editor may only take a call when the user writes the next line.
        thread::spawn(move || {
            for () in received {
                let _ = printer.print(NOTHING.into());
            }
        });
        Self {
            waiting: Arc::default(),
            calls,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whole lines.
    fn print(&self, text: &str) {
        let mut waiting = self.lock();
        if !waiting.is_writing {
            return write_lines(text);
        }
        if waiting.text.is_empty() {
            let _ = self.calls.send(());
        }
        waiting.text.push_str(text);
    }

    /// Call this as soon as the editor has returned.
    pub fn end_line(&self) {
        let mut waiting = self.lock();
        waiting.is_writing = false;
        write_lines(&mem::take(&mut waiting.text));
    }
}

/// When the user presses Ctrl+C, a terminal on Unix also forgets what it hasn't shown yet. That can
/// be the end of the user's line, and nothing else should be in the same one.
fn write_lines(text: &str) {
    const EMPTY_LINE: &str = "\r\x1b[K";
    if !text.is_empty() {
        write_out(&format!("{EMPTY_LINE}{text}"));
    }
}

impl Highlighter for Above {
    /// What's returned should be as wide as the prompt. As the text ends with a line break, that's
    /// true for the last line, and the editor never looks at the others.
    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(&'s self, prompt: &'p str, _: bool) -> Cow<'b, str> {
        let mut waiting = self.lock();
        waiting.is_writing = true;
        let mut text = mem::take(&mut waiting.text);
        text.push_str(prompt);
        Cow::Owned(text)
    }
}

impl Helper for Above {}
impl Completer for Above {
    type Candidate = String;
}
impl Hinter for Above {
    type Hint = String;
}
impl Validator for Above {}

/// Hides what the user writes.
struct Hidden;

impl Highlighter for Hidden {
    /// The editor counts the lines, and pasted text may have several.
    fn highlight<'l>(&self, line: &'l str, _: usize) -> Cow<'l, str> {
        let hide = |c| if c == '\n' { c } else { '*' };
        Cow::Owned(line.chars().map(hide).collect())
    }

    fn highlight_char(&self, _: &str, _: usize, _: CmdKind) -> bool {
        true
    }
}

impl Helper for Hidden {}
impl Completer for Hidden {
    type Candidate = String;
}
impl Hinter for Hidden {
    type Hint = String;
}
impl Validator for Hidden {}

/// Reads a line that nobody should see. Blocks. `None` if there won't be one.
pub fn read_hidden(prompt: &str) -> io::Result<Option<String>> {
    // Without colours, the editor wouldn't ask how to show the line.
    let config = editor::on_its_own().color_mode(ColorMode::Forced).build();
    let mut editor = editor::new(config, None).map_err(io::Error::other)?;
    editor.set_helper(Some(Hidden));
    editor::read(&mut editor, prompt)
}

/// The first lines of a prompt, as a quotation.
fn quoted(text: &str, most: usize) -> String {
    let count = text.lines().count();
    let mut lines: Vec<String> = text
        .lines()
        .take(most)
        .map(|it| format!("> {it}"))
        .collect();
    if count > most {
        lines.push(format!("> ({} more lines)", count - most));
    }
    lines.join("\n")
}

/// Whether a person is in front of this program.
pub fn has_user() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use sepulkit_link::remote::{address::Address, code::Code, invitation::Invitation};

    use super::*;

    #[test]
    fn a_character_is_two_squares() {
        let address = Address::new("192.168.1.20", 7373);
        let code = Code::random().unwrap();
        let squares = Invitation::new(code, [address]).squares().unwrap();
        let lines = lines_of(&squares);
        let side = squares.side() + 4;
        assert_eq!(lines.len() as i32, (side + 1) / 2);
        let lines: Vec<Vec<char>> = lines.iter().map(|line| line.chars().collect()).collect();
        for (at, line) in lines.iter().enumerate() {
            assert_eq!(line.len() as i32, side);
            for (x, shown) in line.iter().enumerate() {
                let is_dark = |below: i32| squares.is_dark(x as i32 - 2, at as i32 * 2 - 2 + below);
                assert_eq!(matches!(shown, '█' | '▀'), is_dark(0));
                assert_eq!(matches!(shown, '█' | '▄'), is_dark(1));
            }
        }
    }
}
