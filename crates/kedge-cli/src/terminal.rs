//! The terminal while nobody edits a line.
//!
//! The editor looks after the terminal, but only as long as the user writes. In between, a terminal
//! on Unix would do what it usually does. It would show at once what's typed, in the middle of
//! everything else. It would drop what's too long for a line, without a word: on macOS that's after
//! 1,024 characters, and on Linux after 4,096. And each line of a pasted text would become a prompt
//! of its own.
//!
//! On Windows, everything waits until the editor asks for it.

pub use self::system::{keep_keys, keep_on};

/// When this is dropped, the terminal is as it was before [`keep_keys`]. The editor may still wait
/// for a key then, so it can't do that itself.
pub struct AsBefore;

impl Drop for AsBefore {
    fn drop(&mut self) {
        system::restore();
    }
}

#[cfg(unix)]
mod system {
    use std::{
        io::{self, Write},
        sync::{Mutex, MutexGuard, PoisonError},
    };

    use rustix::termios::{
        LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr,
    };

    struct Modes {
        before: Termios,
        keeping: Termios,
    }

    /// `None` before the first line and after the last one. So nobody can change the terminal any
    /// more once it was restored.
    static MODES: Mutex<Option<Modes>> = Mutex::new(None);

    fn modes() -> MutexGuard<'static, Option<Modes>> {
        MODES.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on, whatever is typed waits for the next line. Ctrl+C still works at once.
    ///
    /// Everything else stays as it is. After Ctrl+Z, a simple shell has to get along with this.
    pub fn keep_keys() {
        let Ok(before) = tcgetattr(io::stdin()) else {
            return;
        };
        let mut keeping = before.clone();
        keeping.local_modes -= LocalModes::ICANON | LocalModes::ECHO | LocalModes::IEXTEN;
        keeping.special_codes[SpecialCodeIndex::VMIN] = 1;
        keeping.special_codes[SpecialCodeIndex::VTIME] = 0;
        *modes() = Some(Modes { before, keeping });
        keep_on();
    }

    /// Has to be called after each line. The editor no longer wants to know then where a pasted
    /// text starts and ends, and after Ctrl+Z, a shell may have changed the rest.
    pub fn keep_on() {
        if let Some(modes) = &*modes() {
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &modes.keeping);
            write("\x1b[?2004h");
        }
    }

    pub fn restore() {
        let mut modes = modes();
        if let Some(modes) = modes.take() {
            write("\x1b[?2004l");
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &modes.before);
        }
    }

    fn write(command: &str) {
        let mut out = io::stdout();
        let _ = out.write_all(command.as_bytes()).and_then(|()| out.flush());
    }
}

#[cfg(windows)]
mod system {
    pub fn keep_keys() {}
    pub fn keep_on() {}
    pub fn restore() {}
}
