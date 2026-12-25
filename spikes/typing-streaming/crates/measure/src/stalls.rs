//! Notices when Windows' window system stands still.
//!
//! Windows handles the windows and messages of all programs under one lock. While that is held for
//! long, every window stops, however fast its program is.

#![allow(unsafe_code)]

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostThreadMessageW, WM_APP,
    },
};

use crate::clock;

/// Usually the round trip takes a few microseconds.
const SLOW: Duration = Duration::from_millis(2);

/// Sends messages to the current thread, which touches no window, and returns when each stall
/// started and ended.
pub fn record_stalls(stop: &AtomicBool) -> Vec<(i64, i64)> {
    let mut stalls: Vec<(i64, i64)> = Vec::new();
    let mut message = MSG::default();
    // SAFETY: takes no arguments.
    let thread = unsafe { GetCurrentThreadId() };
    // SAFETY: the pointer is valid for the call, which gives this thread a message queue.
    let _ = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE) };
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1));
        let started_at = clock::now();
        // SAFETY: the message carries no pointers, and `message` is valid for the call.
        let arrived = unsafe {
            PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0)).is_ok()
                && PeekMessageW(&mut message, None, WM_APP, WM_APP, PM_REMOVE).as_bool()
        };
        let ended_at = clock::now();
        if arrived && ended_at - started_at > clock::ticks(SLOW) {
            // The lock is often taken again at once, so one stall holds up several round trips.
            match stalls.last_mut() {
                Some(last) if started_at - last.1 < clock::ticks(2 * SLOW) => last.1 = ended_at,
                _ => stalls.push((started_at, ended_at)),
            }
        }
    }
    stalls
}
