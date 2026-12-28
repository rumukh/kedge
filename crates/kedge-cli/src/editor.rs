//! Lines that somebody writes, and what they paste into them.
//!
//! Pasted text never sends anything by itself. All of it goes into the line, the user sees it there,
//! and only their own Enter sends it. Otherwise, each line of a log would become a prompt, and a `y`
//! with a line break would approve something.
//!
//! On Unix, the terminal says where a pasted text starts and ends, and rustyline knows what that
//! means. On Windows, [`pasted`] finds it out.

use std::{
    io::{self, IsTerminal, Write},
    thread,
    time::Duration,
};

use rustyline::{
    Behavior, Config, Editor, Helper, config::Builder, error::ReadlineError,
    history::DefaultHistory,
};

use crate::terminal;

#[cfg(windows)]
mod pasted;

/// Then nobody ends this program because of Ctrl+C.
const LONGEST_END: Duration = Duration::from_secs(2);

/// Whoever reads from a terminal has to use this one.
pub fn new<H: Helper>(config: Config) -> rustyline::Result<Editor<H, DefaultHistory>> {
    // The program may end while the editor still waits for a key.
    terminal::remember();
    #[cfg_attr(unix, expect(unused_mut))]
    let mut editor = Editor::with_config(config)?;
    #[cfg(windows)]
    if terminal::has_keys() {
        pasted::watch(&mut editor)?;
    }
    Ok(editor)
}

/// For everything but a conversation. The output of the program may go into a file then, so the
/// editor looks for the terminal by itself.
pub fn on_its_own() -> Builder {
    let behavior = match terminal::has_keys() {
        true => Behavior::PreferTerm,
        false => Behavior::Stdio,
    };
    Config::builder().auto_add_history(false).behavior(behavior)
}

/// Blocks. `None` if there won't be another line. Ctrl+C does what it does without an editor.
pub fn read<H: Helper>(
    editor: &mut Editor<H, DefaultHistory>,
    prompt: &str,
) -> io::Result<Option<String>> {
    // Without one, the editor wouldn't notice anything but keys, such as a new size of the window.
    let _printer = editor.create_external_printer();
    match editor.readline(prompt) {
        Ok(line) => Ok(Some(line)),
        Err(ReadlineError::Eof) => Ok(None),
        Err(ReadlineError::Interrupted) => {
            terminal::press_ctrl_c();
            thread::sleep(LONGEST_END);
            Err(io::ErrorKind::Interrupted.into())
        }
        Err(error) => Err(io::Error::other(error)),
    }
}

/// The lines of the standard input. Only a person gets an editor for them.
pub struct Lines(Option<Editor<(), DefaultHistory>>);

impl Lines {
    pub fn open() -> io::Result<Self> {
        let editor = terminal::has_keys().then(|| new(on_its_own().build()));
        let editor = editor.transpose().map_err(io::Error::other);
        editor.map(Self)
    }

    /// Blocks. `None` if there won't be another line. A script doesn't get to see the prompt.
    pub fn next(&mut self, prompt: &str) -> io::Result<Option<String>> {
        if let Some(editor) = &mut self.0 {
            return read(editor, prompt);
        }
        if io::stdin().is_terminal() {
            let _ = write!(anstream::stderr(), "{prompt}");
        }
        io::stdin().lines().next().transpose()
    }
}

/// Asks for a single line.
pub fn ask(prompt: &str) -> io::Result<Option<String>> {
    Lines::open()?.next(prompt)
}
