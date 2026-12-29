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
    time::{Duration, Instant},
};

use rustyline::{
    Behavior, Cmd, ConditionalEventHandler, Config, Editor, Event, EventContext, EventHandler,
    Helper, RepeatCount, config::Builder, error::ReadlineError, history::DefaultHistory,
};
use tokio::sync::watch::Sender;

use crate::terminal;

#[cfg(windows)]
mod pasted;

/// Then nobody ends this program because of Ctrl+C.
const LONGEST_END: Duration = Duration::from_secs(2);

/// Whoever reads from a terminal has to use this one. `last_key` always gets the time of the last
/// key.
pub fn new<H: Helper>(
    config: Config,
    last_key: Option<Sender<Instant>>,
) -> rustyline::Result<Editor<H, DefaultHistory>> {
    // The program may end while the editor still waits for a key.
    terminal::remember();
    let mut editor = Editor::with_config(config)?;
    if terminal::has_keys() {
        let listener = Listener {
            last_key,
            #[cfg(windows)]
            pasted: pasted::Watcher::new()?,
        };
        let listener = EventHandler::Conditional(Box::new(listener));
        editor.bind_sequence(Event::Any, listener);
    }
    Ok(editor)
}

/// Gets every key before the editor does something with it.
struct Listener {
    last_key: Option<Sender<Instant>>,
    #[cfg(windows)]
    pasted: pasted::Watcher,
}

impl ConditionalEventHandler for Listener {
    /// `None` means that the key does what it usually does.
    fn handle(&self, event: &Event, _: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        if let Some(last_key) = &self.last_key {
            last_key.send_replace(Instant::now());
        }
        self.pasted(event)
    }
}

impl Listener {
    /// If somebody has pasted a text that starts with this key, it's all of that.
    #[cfg(windows)]
    fn pasted(&self, key: &Event) -> Option<Cmd> {
        self.pasted.look(key)
    }

    #[cfg(unix)]
    fn pasted(&self, _: &Event) -> Option<Cmd> {
        None
    }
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
        let editor = terminal::has_keys().then(|| new(on_its_own().build(), None));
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
