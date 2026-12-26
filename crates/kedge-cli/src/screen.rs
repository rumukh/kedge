//! Where text goes: to a script, to a page, or above the line that the user is writing.

use std::{
    borrow::Cow,
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    process,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::Duration,
};

use rustyline::ExternalPrinter;

use crate::transcript::Screen;

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const PLAIN: &str = "\x1b[0m";

/// How long to wait until everything is on the screen.
const LONGEST_FLUSH: Duration = Duration::from_millis(300);

/// Prints to the standard output. A script gets exactly this text, and a person sees it
/// [`clean`].
pub fn print(text: &str) {
    match io::stdout().is_terminal() {
        true => write_out(&clean(text)),
        false => write_out(text),
    }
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
    let _ = writeln!(anstream::stderr(), "{}", clean(line));
}

/// Shows characters that would do something to the terminal, or that change what other text looks
/// like. Everything that comes from models and commands can have them, and a user who's asked for
/// approval has to see what's really there.
pub fn clean(text: &str) -> Cow<'_, str> {
    if !text.contains(is_tricky) {
        return Cow::Borrowed(text);
    }
    let mut clean = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            // Half of a line break. Alone, it would go back to the start of the line.
            '\r' => {}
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
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => true,
        // An invisible copy of ASCII.
        '\u{E0000}'..='\u{E007F}' => true,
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
        let _ = writeln!(anstream::stderr(), "{DIM}{}{PLAIN}", clean(line));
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
    printer: Option<Printer>,
    /// The start of a line that isn't complete yet.
    line: String,
    has_color: bool,
    /// The user has written this prompt a moment ago, so it's still on the screen.
    pub just_written: Option<String>,
}

impl Console {
    /// Without a printer, everything goes to the standard output.
    pub fn new(printer: Option<Box<dyn ExternalPrinter + Send>>) -> Self {
        let choice = anstream::stdout().current_choice();
        Self {
            has_color: printer.is_some() && choice != anstream::ColorChoice::Never,
            printer: printer.map(Printer::new),
            line: String::new(),
            just_written: None,
        }
    }

    fn print(&mut self, style: &str, text: &str) {
        let Some(printer) = &self.printer else {
            return print(&format!("{text}\n"));
        };
        let text = clean(text);
        printer.print(match self.has_color && !style.is_empty() {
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

    /// Waits until everything is on the screen. Call this before the user can write again.
    pub fn flush(&self) {
        if let Some(printer) = &self.printer {
            printer.flush();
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

/// Prints above the line that the user is writing.
///
/// This happens on a thread of its own, because it blocks from the moment when a line is complete
/// until somebody reads the next one. If the rest of the program had to wait for that, nobody
/// would ever read it.
struct Printer(Sender<Print>);

enum Print {
    Text(String),
    /// Everything before this is printed.
    Done(Sender<()>),
}

impl Printer {
    fn new(mut printer: Box<dyn ExternalPrinter + Send>) -> Self {
        let (queue, orders): (_, Receiver<Print>) = channel();
        thread::spawn(move || {
            for order in orders {
                match order {
                    Print::Text(text) => {
                        if printer.print(text.clone()).is_err() {
                            write_out(&text);
                        }
                    }
                    Print::Done(done) => drop(done.send(())),
                }
            }
        });
        Self(queue)
    }

    fn print(&self, text: String) {
        let _ = self.0.send(Print::Text(text));
    }

    fn flush(&self) {
        let (done, is_done) = channel();
        let _ = self.0.send(Print::Done(done));
        let _ = is_done.recv_timeout(LONGEST_FLUSH);
    }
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
        assert_eq!(clean("a\r\nb\rc"), "a\nbc");
        assert_eq!(clean("\x1b[2Jrm\x08\x08ls"), "\\u{1b}[2Jrm\\u{8}\\u{8}ls");
        assert_eq!(clean("\u{202e}txt.exe"), "\\u{202e}txt.exe");
        assert_eq!(clean("\u{9b}31m"), "\\u{9b}31m");
    }
}
