//! The terminal while nobody edits a line.
//!
//! The editor looks after the terminal, but only as long as the user writes. In between, a terminal
//! on Unix would do what it usually does. It would show at once what's typed, in the middle of
//! everything else. It would drop what's too long for a line, without a word: on macOS that's after
//! 1,024 characters, and on Linux after 4,096. And each line of a pasted text would become a prompt
//! of its own.
//!
//! On Windows, everything waits until the editor asks for it.

use std::{env, future::pending};

pub use self::system::{keep_keys, keep_on, press_ctrl_c, remember};
use crate::link::Result;

/// Hears each Ctrl+C from the moment it's made. `tokio::signal::ctrl_c` only hears one while somebody waits for it. So if
/// that's done twice, one in between would be lost, and nothing would happen.
pub struct CtrlC(
    #[cfg(unix)] tokio::signal::unix::Signal,
    #[cfg(windows)] tokio::signal::windows::CtrlC,
);

impl CtrlC {
    pub fn hear() -> Result<Self> {
        #[cfg(unix)]
        let heard = {
            use tokio::signal::unix::{SignalKind, signal};
            signal(SignalKind::interrupt())
        };
        #[cfg(windows)]
        let heard = tokio::signal::windows::ctrl_c();
        let heard = heard.map_err(|error| format!("Nobody hears Ctrl+C here: {error}."))?;
        Ok(Self(heard))
    }

    /// Returns at once if that was before.
    pub async fn is_pressed(&mut self) {
        if self.0.recv().await.is_none() {
            pending().await
        }
    }
}

/// When this is dropped, the terminal is as it was before the first line. The editor may still wait
/// for a key then, so it can't do that itself.
pub struct AsBefore;

impl Drop for AsBefore {
    fn drop(&mut self) {
        system::restore();
    }
}

/// Whether somebody types in a terminal that the editor can work with. All others only give whole
/// lines.
pub fn has_keys() -> bool {
    const WITHOUT: [&str; 3] = ["cons25", "dumb", "emacs"];
    let name = env::var("TERM").unwrap_or_default();
    system::is_terminal() && !WITHOUT.iter().any(|it| it.eq_ignore_ascii_case(&name))
}

#[cfg(unix)]
mod system {
    use std::{
        fs::OpenOptions,
        io::{self, IsTerminal, Write},
        sync::{Mutex, MutexGuard, PoisonError},
    };

    use rustix::{
        process::{Signal, getpgrp, kill_current_process_group},
        termios::{
            LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcgetpgrp, tcsetattr,
        },
    };

    struct Modes {
        before: Termios,
        /// Between two lines. `None` if nothing has to happen there.
        keeping: Option<Termios>,
    }

    /// `None` before the first line and after the last one. So nobody can change the terminal any
    /// more once it was restored.
    static MODES: Mutex<Option<Modes>> = Mutex::new(None);

    fn modes() -> MutexGuard<'static, Option<Modes>> {
        MODES.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_terminal() -> bool {
        io::stdin().is_terminal()
    }

    /// Has to be called before the first line.
    pub fn remember() {
        let mut modes = modes();
        if modes.is_none() {
            let before = tcgetattr(io::stdin()).ok();
            *modes = before.map(|before| Modes {
                before,
                keeping: None,
            });
        }
    }

    /// From now on, whatever is typed waits for the next line. Ctrl+C still works at once.
    ///
    /// Everything else stays as it is. After Ctrl+Z, a simple shell has to get along with this.
    pub fn keep_keys() {
        remember();
        if let Some(modes) = &mut *modes() {
            let mut keeping = modes.before.clone();
            keeping.local_modes -= LocalModes::ICANON | LocalModes::ECHO | LocalModes::IEXTEN;
            keeping.special_codes[SpecialCodeIndex::VMIN] = 1;
            keeping.special_codes[SpecialCodeIndex::VTIME] = 0;
            modes.keeping = Some(keeping);
        }
        keep_on();
    }

    /// Has to be called after each line. The editor no longer wants to know then where a pasted
    /// text starts and ends, and after Ctrl+Z, a shell may have changed the rest.
    pub fn keep_on() {
        if let Some(Modes {
            keeping: Some(keeping),
            ..
        }) = &*modes()
        {
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, keeping);
            write("\x1b[?2004h");
        }
    }

    pub fn restore() {
        let Some(Modes { before, .. }) = modes().take() else {
            return;
        };
        // In the background, the terminal belongs to somebody else, and changing it would stop
        // this program.
        let is_in_background = tcgetpgrp(io::stdin()).is_ok_and(|owner| owner != getpgrp());
        if !is_in_background {
            write("\x1b[?2004l");
            let _ = tcsetattr(io::stdin(), OptionalActions::Now, &before);
        }
    }

    /// Writes to the terminal, even if the output goes somewhere else.
    fn write(command: &str) {
        let mut out = io::stdout();
        if out.is_terminal() {
            let _ = out.write_all(command.as_bytes()).and_then(|()| out.flush());
        } else if let Ok(mut terminal) = OpenOptions::new().write(true).open("/dev/tty") {
            let _ = terminal.write_all(command.as_bytes());
        }
    }

    /// For all programs in this terminal, as if the user had pressed it.
    pub fn press_ctrl_c() {
        let _ = kill_current_process_group(Signal::INT);
    }
}

#[cfg(windows)]
mod system {
    use std::{
        io::Write,
        sync::{Mutex, MutexGuard, PoisonError},
    };

    pub use crate::console::{is_input as is_terminal, press_ctrl_c};

    use crate::console::Keys;

    struct Modes {
        keys: Keys,
        before: u32,
        has_asked: bool,
    }

    /// `None` before the first line and after the last one.
    static MODES: Mutex<Option<Modes>> = Mutex::new(None);

    fn modes() -> MutexGuard<'static, Option<Modes>> {
        MODES.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has to be called before the first line.
    pub fn remember() {
        let mut modes = modes();
        if modes.is_none()
            && let Ok(keys) = Keys::open()
            && let Some(before) = keys.mode()
        {
            *modes = Some(Modes {
                keys,
                before,
                has_asked: false,
            });
        }
    }

    /// Windows Terminal warns before it pastes several lines, unless the program has asked it to
    /// say where they start and end. The answer never arrives, but the warning isn't needed.
    pub fn keep_keys() {
        remember();
        if let Some(modes) = &mut *modes() {
            modes.has_asked = true;
            write("\x1b[?2004h");
        }
    }

    pub fn keep_on() {}

    pub fn restore() {
        if let Some(modes) = modes().take() {
            if modes.has_asked {
                write("\x1b[?2004l");
            }
            modes.keys.set_mode(modes.before);
        }
    }

    fn write(command: &str) {
        let mut out = anstream::stdout();
        let _ = out.write_all(command.as_bytes()).and_then(|()| out.flush());
    }
}
