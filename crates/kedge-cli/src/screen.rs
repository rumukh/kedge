//! Where text goes: to a script, to a page, or above the line that the user is writing.

use std::io::{IsTerminal, Write};

use rustyline::ExternalPrinter;

use crate::transcript::Screen;

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const PLAIN: &str = "\x1b[0m";

/// For single commands. The model's words go to the standard output, where a script can take
/// them, and everything else to the standard error output.
pub struct Script;

impl Screen for Script {
    fn say(&mut self, piece: &str) {
        anstream::print!("{piece}");
        let _ = anstream::stdout().flush();
    }

    fn note(&mut self, line: &str) {
        anstream::eprintln!("{DIM}{line}{PLAIN}");
    }

    /// The user has just written it.
    fn prompt(&mut self, _: &str, _: &str) {}
}

/// Everything goes to the standard output, to be read from top to bottom.
pub struct Page;

impl Screen for Page {
    fn say(&mut self, piece: &str) {
        anstream::print!("{piece}");
        let _ = anstream::stdout().flush();
    }

    fn note(&mut self, line: &str) {
        anstream::println!("{DIM}{line}{PLAIN}");
    }

    fn prompt(&mut self, _: &str, text: &str) {
        anstream::println!("{BOLD}{}{PLAIN}\n", quoted(text));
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
    printer: Option<Box<dyn ExternalPrinter + Send>>,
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
            printer,
            line: String::new(),
            just_written: None,
        }
    }

    fn print(&mut self, style: &str, text: &str) {
        let text = match self.has_color && !style.is_empty() {
            true => format!("{style}{text}{PLAIN}\n"),
            false => format!("{text}\n"),
        };
        let printed = self.printer.as_mut().map(|it| it.print(text.clone()));
        if !matches!(printed, Some(Ok(()))) {
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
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
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}
