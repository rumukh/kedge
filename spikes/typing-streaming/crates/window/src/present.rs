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
    thread::Thread,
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
    System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentThread, GetCurrentThreadId,
        SetPriorityClass, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    },
    UI::WindowsAndMessaging::{HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos},
};

/// How long the steady pump goes on after the last frame before it parks.
const PARK_AFTER: Duration = Duration::from_millis(100);

/// When to ask for a paint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PumpMode {
    /// Ask over and over again.
    steady: Option<Pace>,
    /// Stop asking while nothing is drawn, instead of going on around the clock.
    parks: bool,
    /// Ask as soon as something has changed, instead of waiting for the next refresh.
    after: Option<Trigger>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    KeyPress,
    /// A key press or new content. Without it, a key press that comes while new content waits to
    /// be drawn first draws that, in a frame that is never presented.
    AnyChange,
}

/// What changed in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Typed,
    Content,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pace {
    Every(Duration),
    /// Once per refresh of the display.
    Refresh,
}

impl PumpMode {
    pub fn after_any_change() -> Self {
        Self {
            after: Some(Trigger::AnyChange),
            ..Self::default()
        }
    }
}

/// `off`, or a list of `key` or `change`, `park` and either `refresh` or a number of
/// milliseconds. The known workaround is `8`.
impl FromStr for PumpMode {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        let mut mode = Self::default();
        for word in text.split(',') {
            match (word, u64::from_str(word)) {
                ("off", _) => {}
                ("key", _) => mode.after = Some(Trigger::KeyPress),
                ("change", _) => mode.after = Some(Trigger::AnyChange),
                ("park", _) => mode.parks = true,
                ("refresh", _) => mode.steady = Some(Pace::Refresh),
                (_, Ok(ms)) if ms > 0 => {
                    mode.steady = Some(Pace::Every(Duration::from_millis(ms)));
                }
                _ => bail!("expected off, key, change, park, refresh or milliseconds, got {word}"),
            }
        }
        Ok(mode)
    }
}

pub struct PaintPump {
    shared: Arc<Shared>,
    steady: Option<Thread>,
    after: Option<(Trigger, Thread)>,
}

struct Shared {
    window: isize,
    stop: AtomicBool,
    created: Instant,
    /// Milliseconds from `created` to the last frame.
    last_frame: AtomicU64,
    steady_parked: AtomicBool,
    change_pending: AtomicBool,
}

impl PaintPump {
    pub fn start(window: isize, mode: PumpMode) -> Self {
        let shared = Arc::new(Shared {
            window,
            stop: AtomicBool::new(false),
            created: Instant::now(),
            last_frame: AtomicU64::new(0),
            steady_parked: AtomicBool::new(false),
            change_pending: AtomicBool::new(false),
        });
        let start = |name: &str, run: Box<dyn FnOnce(&Shared) + Send>| {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    // It only wakes up to pass on a request, so it never holds up other work.
                    raise_thread_priority();
                    run(&shared);
                })
                .expect("a thread can be started")
                .thread()
                .clone()
        };
        Self {
            steady: mode.steady.map(|pace| {
                start(
                    "steady paint pump",
                    Box::new(move |shared| shared.paint_steadily(pace, mode.parks)),
                )
            }),
            after: mode.after.map(|trigger| {
                let thread = start("change paint pump", Box::new(Shared::paint_after_changes));
                (trigger, thread)
            }),
            shared,
        }
    }

    /// Call this when something visible has changed.
    pub fn changed(&self, change: Change) {
        if let Some((trigger, thread)) = &self.after
            && (*trigger == Trigger::AnyChange || change == Change::Typed)
        {
            self.shared.change_pending.store(true, Ordering::Release);
            thread.unpark();
        }
    }

    /// Call this whenever a frame is drawn, whether or not it was presented.
    pub fn frame_drawn(&self) {
        let now = self.shared.created.elapsed().as_millis() as u64;
        self.shared.last_frame.store(now, Ordering::Release);
        if let Some(thread) = &self.steady
            && self.shared.steady_parked.load(Ordering::Acquire)
        {
            thread.unpark();
        }
    }
}

impl Drop for PaintPump {
    fn drop(&mut self) {
        // Not joined: a pump may be waiting for this very thread to paint.
        self.shared.stop.store(true, Ordering::Release);
        if let Some(thread) = &self.steady {
            thread.unpark();
        }
        if let Some((_, thread)) = &self.after {
            thread.unpark();
        }
    }
}

impl Shared {
    fn paint_after_changes(&self) {
        while !self.stop.load(Ordering::Acquire) {
            if !self.change_pending.swap(false, Ordering::AcqRel) {
                std::thread::park();
            } else if !self.paint() {
                break;
            }
        }
    }

    fn paint_steadily(&self, pace: Pace, parks: bool) {
        while !self.stop.load(Ordering::Acquire) {
            let idle = (self.created.elapsed().as_millis() as u64)
                .saturating_sub(self.last_frame.load(Ordering::Acquire));
            if parks && u128::from(idle) > PARK_AFTER.as_millis() {
                self.steady_parked.store(true, Ordering::Release);
                // A frame drawn just before the flag was set must not be missed for long.
                std::thread::park_timeout(Duration::from_millis(250));
                self.steady_parked.store(false, Ordering::Release);
            }
            match pace {
                Pace::Every(interval) => std::thread::sleep(interval),
                Pace::Refresh => {
                    // SAFETY: takes no arguments. It fails while there is no compositor.
                    if unsafe { DwmFlush() }.is_err() {
                        std::thread::sleep(Duration::from_millis(16));
                    }
                }
            }
            if !self.paint() {
                break;
            }
        }
    }

    /// Makes the window's thread draw if needed and present, before any message that waits in its
    /// queue. Returns once that is done, so requests can't pile up. `false` if the window is gone.
    fn paint(&self) -> bool {
        #[cfg(feature = "profiler")]
        let start = Instant::now();
        // SAFETY: no pointers. A closed window makes the call fail.
        let open = unsafe {
            RedrawWindow(
                Some(HWND(self.window as _)),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW,
            )
        };
        #[cfg(feature = "profiler")]
        crate::costs::note("a forced paint", start);
        open.as_bool()
    }
}

pub fn current_thread_id() -> u32 {
    // SAFETY: takes no arguments.
    unsafe { GetCurrentThreadId() }
}

/// Which of this program's threads run before the normal threads of other programs, such as
/// compilers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    Normal,
    /// Only the UI thread. It still stalls when it needs a lock that a background thread holds,
    /// and that thread doesn't get to run.
    UiThread,
    /// All threads, so that nothing the UI thread waits for is starved either.
    Process,
}

impl FromStr for Priority {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> Result<Self> {
        Ok(match text {
            "normal" => Self::Normal,
            "ui" => Self::UiThread,
            "process" => Self::Process,
            _ => bail!("expected normal, ui or process, got {text}"),
        })
    }
}

impl Priority {
    /// Call this on the UI thread.
    pub fn apply(self) {
        match self {
            Self::Normal => {}
            Self::UiThread => raise_thread_priority(),
            Self::Process => {
                // SAFETY: the pseudo handle of the current process is always valid. The class is
                // one that needs no special rights.
                let raised =
                    unsafe { SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS) };
                if let Err(error) = raised {
                    eprintln!("can't raise the program's priority: {error}");
                }
            }
        }
    }
}

/// Runs the current thread before the normal threads of other programs, such as compilers.
pub fn raise_thread_priority() {
    // SAFETY: the pseudo handle of the current thread is always valid.
    if let Err(error) = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } {
        eprintln!("can't raise the thread's priority: {error}");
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
