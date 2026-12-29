//! The console of Windows, as far as the editor doesn't know it.

#![allow(unsafe_code)]

use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::io::AsRawHandle,
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    System::{
        Console::{
            CTRL_C_EVENT, GenerateConsoleCtrlEvent, GetConsoleMode, INPUT_RECORD, KEY_EVENT,
            LEFT_ALT_PRESSED, LEFT_CTRL_PRESSED, PeekConsoleInputW, RIGHT_ALT_PRESSED,
            RIGHT_CTRL_PRESSED, ReadConsoleInputW, SetConsoleMode, WINDOW_BUFFER_SIZE_EVENT,
        },
        Threading::WaitForSingleObject,
    },
    UI::Input::KeyboardAndMouse::{
        VK_CAPITAL, VK_CONTROL, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_NUMPAD0, VK_NUMPAD9, VK_RWIN,
        VK_SCROLL, VK_SHIFT,
    },
};

/// Everything that happens to the keys waits in the console until somebody takes it.
pub struct Keys(File);

/// What a single event means.
pub enum Key {
    /// A part of a text, in UTF-16.
    Text(u16),
    /// Such as a key that's released.
    Nothing,
    /// Only the editor knows what to do.
    Command,
}

impl Keys {
    /// Of the console that this program runs in, whatever the standard input is.
    pub fn open() -> io::Result<Self> {
        let console = OpenOptions::new().read(true).write(true).open("CONIN$");
        console.map(Self)
    }

    pub fn mode(&self) -> Option<u32> {
        mode_of(&self.0)
    }

    pub fn set_mode(&self, mode: u32) {
        // SAFETY: The handle is open.
        unsafe { SetConsoleMode(self.0.as_raw_handle(), mode) };
    }

    /// What comes next, as soon as there's something. It stays there. Empty if nothing comes in
    /// time.
    pub fn next(&self, patience: Duration) -> Vec<Key> {
        const MOST: u32 = 2048;
        let console = self.0.as_raw_handle();
        let end = Instant::now() + patience;
        let mut records = vec![INPUT_RECORD::default(); MOST as usize];
        loop {
            let mut count = 0;
            // SAFETY: The handle is open, and there's room for so many of them.
            let has_worked =
                unsafe { PeekConsoleInputW(console, records.as_mut_ptr(), MOST, &mut count) } != 0;
            let left = end.saturating_duration_since(Instant::now());
            if !has_worked || count > 0 || left.is_zero() {
                return records.iter().take(count as usize).map(meaning).collect();
            }
            // SAFETY: The handle is open.
            unsafe { WaitForSingleObject(console, left.as_millis() as u32 + 1) };
        }
    }

    /// Takes so many of them. They have to be there.
    pub fn take(&self, count: usize) {
        if count > 0 {
            let mut records = vec![INPUT_RECORD::default(); count];
            let mut taken = 0;
            let console = self.0.as_raw_handle();
            // SAFETY: The handle is open, and there's room for so many of them.
            unsafe { ReadConsoleInputW(console, records.as_mut_ptr(), count as u32, &mut taken) };
        }
    }
}

/// Some terminals aren't a console, such as the window of Git Bash. They only give whole lines.
pub fn is_input() -> bool {
    mode_of(&io::stdin()).is_some()
}

fn mode_of(input: &impl AsRawHandle) -> Option<u32> {
    let mut mode = 0;
    // SAFETY: There's room for the mode. If it isn't a console, that's an error and nothing else.
    let is_console = unsafe { GetConsoleMode(input.as_raw_handle(), &mut mode) } != 0;
    is_console.then_some(mode)
}

/// For all programs in this console, as if the user had pressed it.
pub fn press_ctrl_c() {
    // SAFETY: It has no pointers.
    unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) };
}

fn meaning(record: &INPUT_RECORD) -> Key {
    const ENTER: u16 = b'\r' as u16;
    const LINE_BREAK: u16 = b'\n' as u16;
    const TAB: u16 = b'\t' as u16;
    match u32::from(record.EventType) {
        KEY_EVENT => {}
        // Then the editor draws the line again.
        WINDOW_BUFFER_SIZE_EVENT => return Key::Command,
        _ => return Key::Nothing,
    }
    // SAFETY: The type says that it's a key.
    let (key, unit) = unsafe {
        let key = record.Event.KeyEvent;
        (key, key.uChar.UnicodeChar)
    };
    // What the keyboard doesn't have comes when Alt is released.
    if key.bKeyDown == 0 && !(key.wVirtualKeyCode == VK_MENU && unit != 0) {
        return Key::Nothing;
    }
    let holds = |keys: u32| key.dwControlKeyState & keys != 0;
    let has_control = holds(LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED);
    let has_alt = holds(LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED);
    match unit {
        ENTER | LINE_BREAK | TAB => Key::Text(unit),
        0 => match key.wVirtualKeyCode {
            VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_NUMLOCK
            | VK_SCROLL => Key::Nothing,
            // Together with Alt, they are a character that comes later.
            VK_NUMPAD0..=VK_NUMPAD9 => Key::Nothing,
            _ => Key::Command,
        },
        ..0x20 | 0x7f..=0x9f => Key::Command,
        // Both together are AltGr, and that's for text.
        _ if has_control != has_alt => Key::Command,
        _ => Key::Text(unit),
    }
}
