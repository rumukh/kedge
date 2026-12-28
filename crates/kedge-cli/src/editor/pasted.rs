//! What was pasted into a console.
//!
//! Windows doesn't say it. Windows Terminal does, but the console between it and this program
//! swallows that. A pasted text just looks as if somebody had pressed all of its keys at the same
//! moment. So this goes by time: nobody has typed a key if the next one is waiting already.
//!
//! That's also true for what somebody has typed while the program was busy. Then it takes another
//! Enter, and nothing is lost.

use std::{
    io,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use rustyline::{
    Cmd, ConditionalEventHandler, Editor, Event, EventContext, EventHandler, Helper, KeyCode,
    KeyEvent, Modifiers, RepeatCount, history::DefaultHistory,
};

use crate::console::{Key, Keys};

/// If nothing else comes for this long, that was all of the text.
const GAP: Duration = Duration::from_millis(50);

/// From now on, the editor knows what was pasted.
pub fn watch<H: Helper>(editor: &mut Editor<H, DefaultHistory>) -> io::Result<()> {
    let watcher = Watcher {
        keys: Keys::open()?,
        last: Mutex::default(),
    };
    let watcher = EventHandler::Conditional(Box::new(watcher));
    editor.bind_sequence(Event::Any, watcher);
    Ok(())
}

struct Watcher {
    keys: Keys,
    /// When the last part of a text has come.
    last: Mutex<Option<Instant>>,
}

impl ConditionalEventHandler for Watcher {
    /// The editor asks this about each key. `None` means that somebody has typed it.
    fn handle(&self, event: &Event, _: RepeatCount, _: bool, _: &EventContext) -> Option<Cmd> {
        let first = character(event.get(0)?)?;
        let waiting = self.keys.next(Duration::ZERO);
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if !is_pasted(first, &waiting, last.map(|last| last.elapsed())) {
            *last = (!is_line_break(first.into())).then(Instant::now);
            return None;
        }
        let text = format!("{first}{}", self.rest()).replace("\r\n", "\n");
        *last = Some(Instant::now());
        Some(Cmd::Insert(1, text.replace('\r', "\n")))
    }
}

impl Watcher {
    /// Takes the text that's waiting, and what still belongs to it.
    fn rest(&self) -> String {
        let mut text = Vec::new();
        loop {
            let patience = match text.is_empty() {
                true => Duration::ZERO,
                false => GAP,
            };
            let keys = self.keys.next(patience);
            let is_command = |key: &Key| matches!(key, Key::Command);
            let end = keys.iter().position(is_command);
            self.keys.take(end.unwrap_or(keys.len()));
            text.extend(written(&keys));
            if keys.is_empty() || end.is_some() {
                return String::from_utf16_lossy(&text);
            }
        }
    }
}

/// `waiting` is what comes after this key, and the last text came `ago`.
fn is_pasted(first: char, waiting: &[Key], ago: Option<Duration>) -> bool {
    // Several Enters and nothing else aren't a text. Somebody may just hold the key down.
    let is_enter = is_line_break(first.into());
    let has_more = written(waiting).any(|unit| !(is_enter && is_line_break(unit.into())));
    // The end of a text can come a little later than everything before it. But if it was a finger,
    // that's still on the key.
    let is_released = matches!(waiting.first(), Some(Key::Nothing));
    has_more || (is_enter && is_released && ago.is_some_and(|ago| ago < GAP))
}

/// The text of these keys, until the first command.
fn written(keys: &[Key]) -> impl Iterator<Item = u16> {
    let units = keys.iter().map_while(|key| match key {
        Key::Text(unit) => Some(Some(*unit)),
        Key::Nothing => Some(None),
        Key::Command => None,
    });
    units.flatten()
}

/// `None` if it isn't a part of a text.
fn character(key: &KeyEvent) -> Option<char> {
    match *key {
        KeyEvent(KeyCode::Char(letter), Modifiers::NONE) => Some(letter),
        KeyEvent(KeyCode::Tab, Modifiers::NONE) => Some('\t'),
        KeyEvent(KeyCode::Enter, _) => Some('\r'),
        // That's how the editor calls a line break.
        KeyEvent(KeyCode::Char('J'), Modifiers::CTRL) => Some('\n'),
        _ => None,
    }
}

fn is_line_break(letter: u32) -> bool {
    ['\r', '\n'].map(u32::from).contains(&letter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_types_several_keys_at_once() {
        const SOON: Option<Duration> = Some(Duration::from_millis(5));
        const LATER: Option<Duration> = Some(Duration::from_millis(500));
        let key = |letter: char| Key::Text(letter as u16);
        let released = || Key::Nothing;

        assert!(!is_pasted('y', &[], None));
        assert!(!is_pasted('y', &[released()], SOON));
        assert!(!is_pasted('y', &[Key::Command, key('e')], None));
        assert!(is_pasted('y', &[released(), key('e')], None));
        assert!(is_pasted('y', &[released(), key('\r')], None));

        assert!(!is_pasted('\r', &[released()], None), "nothing was typed");
        assert!(!is_pasted('\r', &[released()], LATER));
        assert!(!is_pasted('\r', &[], SOON), "the finger is still on it");
        assert!(
            is_pasted('\r', &[released()], SOON),
            "it's the end of a text"
        );
        assert!(!is_pasted('\r', &[released(), key('\r')], None));
        assert!(is_pasted('\r', &[released(), key('\n'), key('y')], None));
    }
}
