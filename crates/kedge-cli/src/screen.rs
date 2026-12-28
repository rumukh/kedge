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
    ColorMode, Config, Editor, ExternalPrinter, Helper,
    completion::Completer,
    highlight::{CmdKind, Highlighter},
    hint::Hinter,
    history::DefaultHistory,
    validate::Validator,
};

use crate::transcript::Screen;

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const PLAIN: &str = "\x1b[0m";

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
        process::exit(0);
    }
    note(&format!("kedge: Can't write the output: {error}"));
    process::exit(1);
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

/// Shows characters that would do something to the terminal, or that change what other text looks
/// like. Everything that comes from models and commands can have them, and a user who's asked for
/// approval has to see what's really there.
pub fn clean(text: &str) -> Cow<'_, str> {
    if !text.contains(is_tricky) {
        return Cow::Borrowed(text);
    }
    let mut clean = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            // Half of a line break.
            '\r' if rest.peek() == Some(&'\n') => {}
            // It would go back to the start of the line and hide what's there. But for PowerShell,
            // for example, another command follows.
            '\r' => clean.push('\n'),
            c if is_tricky(c) => drop(write!(clean, "{}", c.escape_unicode())),
            c => clean.push(c),
        }
    }
    Cow::Owned(clean)
}

fn is_tricky(c: char) -> bool {
    match c {
        '\n' | '\t' => false,
        // These change the order in which text is shown.
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' => true,
        '\u{2066}'..='\u{2069}' => true,
        // These are invisible. Emojis and some scripts need the joiners and the variation selectors,
        // so those aren't among them.
        '\u{00AD}' | '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' => true,
        '\u{180B}'..='\u{180F}' | '\u{200B}' | '\u{2060}'..='\u{2065}' => true,
        '\u{206A}'..='\u{206F}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' => true,
        '\u{FFF0}'..='\u{FFF8}' | '\u{E0000}'..='\u{E00FF}' | '\u{E01F0}'..='\u{E0FFF}' => true,
        c => c.is_control(),
    }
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
    fn prompt(&mut self, _: &str, _: &str) {}
}

/// Everything goes to the standard output, to be read from top to bottom.
pub struct Page;

impl Screen for Page {
    fn say(&mut self, piece: &str) {
        print(piece);
    }

    fn note(&mut self, line: &str) {
        write_out(&format!("{DIM}{}{PLAIN}\n", clean(line)));
    }

    fn prompt(&mut self, _: &str, text: &str) {
        write_out(&format!("{BOLD}{}{PLAIN}\n\n", clean(&quoted(text))));
    }
}

/// Shows nothing, for JSON.
pub struct Silent;

impl Screen for Silent {
    fn say(&mut self, _: &str) {}
    fn note(&mut self, _: &str) {}
    fn prompt(&mut self, _: &str, _: &str) {}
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

    fn prompt(&mut self, turn: &str, text: &str) {
        self.end_line();
        if self.just_written.take().as_deref() != Some(turn) {
            self.print(BOLD, &quoted(text));
        }
    }

    fn whole_question(&self) -> &'static str {
        "/question"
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
            return write_out(text);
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
        write_out(&mem::take(&mut waiting.text));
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
    fn highlight<'l>(&self, line: &'l str, _: usize) -> Cow<'l, str> {
        Cow::Owned("*".repeat(line.chars().count()))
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

/// Reads a line that nobody should see. Blocks.
pub fn read_hidden(prompt: &str) -> io::Result<String> {
    let config = Config::builder()
        .auto_add_history(false)
        // Without colours, it wouldn't ask how to show the line.
        .color_mode(ColorMode::Forced)
        .build();
    let editor = Editor::<Hidden, DefaultHistory>::with_config(config);
    let mut editor = editor.map_err(io::Error::other)?;
    editor.set_helper(Some(Hidden));
    editor.readline(prompt).map_err(io::Error::other)
}

/// Long prompts are the user's own, so their start is enough.
fn quoted(text: &str) -> String {
    const MOST: usize = 12;
    let count = text.lines().count();
    let mut lines: Vec<String> = text
        .lines()
        .take(MOST)
        .map(|it| format!("> {it}"))
        .collect();
    if count > MOST {
        lines.push(format!("> ({} more lines)", count - MOST));
    }
    lines.join("\n")
}

/// Whether a person is in front of this program.
pub fn has_user() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_that_a_model_writes_can_control_the_terminal() {
        let harmless = "Größe\t10 — 👩‍💻\n";
        assert_eq!(clean(harmless), harmless);
        assert_eq!(clean("a\r\nb\rc"), "a\nb\nc");
        assert_eq!(clean("\x1b[2Jrm\x08\x08ls"), "\\u{1b}[2Jrm\\u{8}\\u{8}ls");
        assert_eq!(clean("\u{202e}txt.exe"), "\\u{202e}txt.exe");
        assert_eq!(clean("\u{9b}31m"), "\\u{9b}31m");
        assert_eq!(clean("a\u{200b}.txt"), "a\\u{200b}.txt");
    }
}
