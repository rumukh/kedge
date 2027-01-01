//! Whether somebody is at work on this computer.

use std::time::Duration;

/// As long as they type or move the mouse at least this often, they're at work.
const PAUSE: Duration = Duration::from_secs(3);

/// Nobody knows that on every system. Then it's `false`.
pub fn is_at_work() -> bool {
    quiet_for().is_some_and(|quiet| quiet < PAUSE)
}

/// How long nobody has pressed a key or moved the mouse, in no program of this user.
#[cfg(windows)]
#[allow(unsafe_code)]
fn quiet_for() -> Option<Duration> {
    use windows_sys::Win32::{
        System::SystemInformation::GetTickCount,
        UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
    };
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: It only writes into this structure, which says how large it is.
    let is_known = unsafe { GetLastInputInfo(&mut last) } != 0;
    // SAFETY: This only reads a clock.
    let now = unsafe { GetTickCount() };
    // It starts again from zero every 49 days.
    is_known.then(|| Duration::from_millis(now.wrapping_sub(last.dwTime).into()))
}

#[cfg(not(windows))]
fn quiet_for() -> Option<Duration> {
    None
}
