//! Gets finished frames onto the screen while key presses keep arriving.
//!
//! GPUI presents only when Windows sends `WM_PAINT`, and Windows does that only once no other
//! message is waiting. Constant input plus background updates can therefore freeze the picture
//! for seconds: <https://github.com/zed-industries/gpui/issues/126>. The known way around it is a
//! second thread that asks for a paint directly, which skips the queue.

#![allow(unsafe_code)]

use std::{
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::HWND,
    Graphics::{
        Dwm::DwmFlush,
        Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow},
    },
    UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos},
};

/// How long the pump goes on after the last frame before it parks.
const PARK_AFTER: Duration = Duration::from_millis(100);

/// When to ask for a paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PumpMode {
    pace: Pace,
    /// Stop while nothing is drawn, instead of forcing paints around the clock.
    parks: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pace {
    Every(Duration),
    /// Once per refresh of the display.
    Refresh,
}

/// `off`, a number of milliseconds or `refresh`. Add `-park` to stop while nothing is drawn.
pub fn parse_pump(text: &str) -> Result<Option<PumpMode>> {
    if text == "off" {
        return Ok(None);
    }
    let (pace, parks) = match text.strip_suffix("-park") {
        Some(pace) => (pace, true),
        None => (text, false),
    };
    let pace = match (pace, u64::from_str(pace)) {
        ("refresh", _) => Pace::Refresh,
        (_, Ok(ms)) if ms > 0 => Pace::Every(Duration::from_millis(ms)),
        _ => bail!("expected off, refresh or a number of milliseconds, got {text}"),
    };
    Ok(Some(PumpMode { pace, parks }))
}

pub struct PaintPump {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

struct Shared {
    stop: AtomicBool,
    created: Instant,
    /// Milliseconds from `created` to the last frame.
    last_frame: AtomicU64,
    parked: AtomicBool,
}

impl PaintPump {
    pub fn start(window: isize, mode: PumpMode) -> Self {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            created: Instant::now(),
            last_frame: AtomicU64::new(0),
            parked: AtomicBool::new(false),
        });
        let thread = std::thread::Builder::new()
            .name("paint pump".into())
            .spawn({
                let shared = shared.clone();
                move || run(&shared, window, mode)
            })
            .expect("a thread can be started");
        Self { shared, thread }
    }

    /// Call this whenever a frame is drawn, whether or not it was presented.
    pub fn frame_drawn(&self) {
        let now = self.shared.created.elapsed().as_millis() as u64;
        self.shared.last_frame.store(now, Ordering::Release);
        if self.shared.parked.load(Ordering::Acquire) {
            self.thread.thread().unpark();
        }
    }
}

impl Drop for PaintPump {
    fn drop(&mut self) {
        // Not joined: the pump may be waiting for this very thread to paint.
        self.shared.stop.store(true, Ordering::Release);
        self.thread.thread().unpark();
    }
}

fn run(shared: &Shared, window: isize, mode: PumpMode) {
    while !shared.stop.load(Ordering::Acquire) {
        let idle = (shared.created.elapsed().as_millis() as u64)
            .saturating_sub(shared.last_frame.load(Ordering::Acquire));
        if mode.parks && u128::from(idle) > PARK_AFTER.as_millis() {
            shared.parked.store(true, Ordering::Release);
            // A frame drawn just before the flag was set must not be missed for long.
            std::thread::park_timeout(Duration::from_millis(250));
            shared.parked.store(false, Ordering::Release);
        }
        match mode.pace {
            Pace::Every(interval) => std::thread::sleep(interval),
            Pace::Refresh => {
                // SAFETY: takes no arguments. It fails while there is no compositor.
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
        }
        // SAFETY: no pointers. A closed window makes the call fail. It returns once the window's
        // thread has painted, so paints can't pile up.
        let window_is_open = unsafe {
            RedrawWindow(
                Some(HWND(window as _)),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW,
            )
        };
        if !window_is_open.as_bool() {
            break;
        }
    }
}

pub fn native_handle(window: &Window) -> Result<isize> {
    let handle = HasWindowHandle::window_handle(window).map_err(|error| anyhow!("{error}"))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get()),
        other => bail!("not a Win32 window: {other:?}"),
    }
}

/// Keeps the window above others without giving it the focus, so that nothing covers it during a
/// run.
pub fn keep_on_top(window: isize) -> Result<()> {
    // SAFETY: no pointers, and the caller's window is open.
    unsafe {
        SetWindowPos(
            HWND(window as _),
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?
    };
    Ok(())
}
