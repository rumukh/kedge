//! Clicks and types in one window without touching the real mouse or keyboard, or the focus.

#![allow(unsafe_code)]

use std::time::Duration;

use anyhow::{Result, ensure};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, PostMessageW, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE,
};

pub struct User {
    hwnd: isize,
    process: u32,
}

impl User {
    pub fn new(hwnd: isize, process: u32) -> Self {
        Self { hwnd, process }
    }

    /// `x` and `y` are physical pixels inside the window.
    pub fn click(&mut self, (x, y): (i32, i32)) -> Result<()> {
        let place = (y as isize) << 16 | (x as isize & 0xffff);
        self.post(WM_MOUSEMOVE, 0, place)?;
        self.post(WM_LBUTTONDOWN, 1, place)?;
        self.post(WM_LBUTTONUP, 0, place)?;
        std::thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    /// Letters and spaces only.
    pub fn type_letters(&mut self, text: &str) -> Result<()> {
        for key in text.to_ascii_uppercase().bytes() {
            // SAFETY: only looks something up in the keyboard layout.
            let scan_code = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) } as isize;
            self.post(WM_KEYDOWN, usize::from(key), 1 | scan_code << 16)?;
            self.post(WM_KEYUP, usize::from(key), 1 | scan_code << 16 | 0b11 << 30)?;
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn post(&self, message: u32, wparam: usize, lparam: isize) -> Result<()> {
        let window = HWND(self.hwnd as _);
        let mut process = 0;
        // SAFETY: the pointer is valid for the call, and a stale handle yields 0.
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        ensure!(process == self.process, "the window is gone");
        // SAFETY: these messages carry no pointers.
        unsafe { PostMessageW(Some(window), message, WPARAM(wparam), LPARAM(lparam))? };
        Ok(())
    }
}
