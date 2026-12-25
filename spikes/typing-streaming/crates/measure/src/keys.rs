//! Presses keys in one window, without touching the keyboard state of the rest of the desktop.

#![allow(unsafe_code)]

use anyhow::{Result, ensure};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW, WM_KEYDOWN, WM_KEYUP},
};

use crate::clock;

/// The A key.
const VIRTUAL_KEY: usize = 0x41;
const SCAN_CODE: isize = 0x1e;

/// A key held down in a single window.
///
/// Keys are posted to the window's own handle, so they can't reach another window. `SendInput`
/// and similar calls would go to whatever has the focus. Posted keys skip the keyboard driver,
/// which adds a few milliseconds of its own to a real press.
pub struct HeldKey {
    hwnd: isize,
    process: u32,
    down: bool,
}

impl HeldKey {
    pub fn new(hwnd: isize, process: u32) -> Self {
        Self {
            hwnd,
            process,
            down: false,
        }
    }

    /// Posts one key-down, as a real keyboard repeats it. Returns when it was posted.
    pub fn press(&mut self) -> Result<i64> {
        self.check_window()?;
        let repeat = isize::from(self.down) << 30;
        let posted_at = clock::now();
        self.post(WM_KEYDOWN, 1 | SCAN_CODE << 16 | repeat)?;
        self.down = true;
        Ok(posted_at)
    }

    pub fn release(&mut self) -> Result<()> {
        if self.down {
            self.check_window()?;
            self.post(WM_KEYUP, 1 | SCAN_CODE << 16 | 0b11 << 30)?;
            self.down = false;
        }
        Ok(())
    }

    /// Window handles are reused, so never post to one that now belongs to another program.
    fn check_window(&self) -> Result<()> {
        let mut process = 0;
        // SAFETY: the pointer is valid for the call, and a stale handle yields 0.
        unsafe { GetWindowThreadProcessId(HWND(self.hwnd as _), Some(&mut process)) };
        ensure!(
            process != 0 && process == self.process,
            "the measured window is gone"
        );
        Ok(())
    }

    fn post(&self, message: u32, lparam: isize) -> Result<()> {
        // SAFETY: key messages carry no pointers.
        unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as _)),
                message,
                WPARAM(VIRTUAL_KEY),
                LPARAM(lparam),
            )?
        };
        Ok(())
    }
}

impl Drop for HeldKey {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
