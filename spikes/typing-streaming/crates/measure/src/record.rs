//! Holds a key down in a window and records what the screen shows meanwhile.

#![allow(unsafe_code)]

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use windows::Win32::{
    Graphics::Dxgi::IDXGIOutput,
    System::{
        Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
        Threading::{
            GetCurrentProcess, GetCurrentThread, HIGH_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
            PROCESS_CREATION_FLAGS, SetPriorityClass, SetThreadPriority, THREAD_PRIORITY,
            THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL,
        },
    },
};

use crate::{
    analysis::Recording, clock, keys::HeldKey, screen::ScreenReader, stalls::record_stalls,
};

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub duration: Duration,
    /// Time between two repeats of the held key. `None` records without typing.
    pub key_interval: Option<Duration>,
    /// Each interval is up to this much shorter or longer, so that presses hit every phase of
    /// the display's refresh instead of drifting slowly through them.
    pub key_jitter: Duration,
}

impl Plan {
    /// A key held down at the fastest repeat rate Windows offers, about 30 per second.
    pub fn held_key(duration: Duration) -> Self {
        Self {
            duration,
            key_interval: Some(Duration::from_micros(33_333)),
            key_jitter: Duration::from_millis(6),
        }
    }

    pub fn without_typing(duration: Duration) -> Self {
        Self {
            key_interval: None,
            ..Self::held_key(duration)
        }
    }
}

/// `reader` must already have found the strip of the window `hwnd`, which belongs to `process`.
pub fn record(
    reader: &mut ScreenReader,
    hwnd: isize,
    process: u32,
    plan: Plan,
) -> Result<Recording> {
    let _awake = KeepDisplayOn::new();
    let _process = ProcessPriority::raise();
    let _priority = Priority::raise(THREAD_PRIORITY_TIME_CRITICAL);
    let stop = AtomicBool::new(false);
    let output = Output(reader.output());

    std::thread::scope(|scope| {
        let vblanks = scope.spawn(|| record_vblanks(&output, &stop));
        let stalls = scope.spawn(|| {
            let _priority = Priority::raise(THREAD_PRIORITY_TIME_CRITICAL);
            record_stalls(&stop)
        });
        let recording = record_screen_and_keys(reader, hwnd, process, plan);
        // Both threads must end even after an error, or the scope never does.
        stop.store(true, Ordering::Relaxed);
        let vblanks = vblanks.join().expect("the refresh thread panicked");
        let stalls = stalls
            .join()
            .expect("the thread that looks for stalls panicked");
        recording.map(|recording| Recording {
            vblanks,
            stalls,
            ..recording
        })
    })
}

fn record_screen_and_keys(
    reader: &mut ScreenReader,
    hwnd: isize,
    process: u32,
    plan: Plan,
) -> Result<Recording> {
    let keys_before = first_key_count(reader, &mut 0)?;
    let started_at = clock::now();
    let stopped_at = started_at + clock::ticks(plan.duration);
    let mut recording = Recording {
        frequency: clock::frequency(),
        started_at,
        stopped_at,
        keys_before,
        ..Default::default()
    };
    let keys = std::thread::spawn(move || hold_key(hwnd, process, plan, stopped_at));

    // Go on for a moment, so that the last key presses still get their image.
    let end = stopped_at + clock::ticks(Duration::from_millis(500));
    while clock::now() < end {
        recover(reader, &mut recording.capture_restarts, |reader| {
            reader.capture(100)
        })?;
        recording.frames.extend(reader.finished(false)?);
    }
    recording.frames.extend(reader.finished(true)?);
    (recording.key_presses, recording.key_delays) =
        keys.join().expect("the key thread panicked")?;
    Ok(recording)
}

/// Waits for the next image and sets the capture up again when Windows took it away.
pub fn next_frame(
    reader: &mut ScreenReader,
    timeout_ms: u32,
    restarts: &mut u32,
) -> Result<Option<crate::ScreenFrame>> {
    recover(reader, restarts, |reader| reader.next(timeout_ms)).map(Option::flatten)
}

/// `None` if Windows took the capture away. It's set up again then.
fn recover<T>(
    reader: &mut ScreenReader,
    restarts: &mut u32,
    attempt: impl FnOnce(&mut ScreenReader) -> Result<T>,
) -> Result<Option<T>> {
    match attempt(reader) {
        Err(error) if ScreenReader::is_lost(&error) => {
            let give_up_at = clock::now() + clock::ticks(Duration::from_secs(5));
            while let Err(error) = reader.restart() {
                if clock::now() > give_up_at {
                    return Err(error);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            *restarts += 1;
            Ok(None)
        }
        other => other.map(Some),
    }
}

fn first_key_count(reader: &mut ScreenReader, restarts: &mut u32) -> Result<u64> {
    let give_up_at = clock::now() + clock::ticks(Duration::from_secs(5));
    while clock::now() < give_up_at {
        if let Some(marker) = next_frame(reader, 100, restarts)?.and_then(|frame| frame.marker) {
            return Ok(marker.keys.into());
        }
    }
    bail!("the window's strip isn't visible, or nothing on the screen changes")
}

/// Returns when each key press was posted, and how much later than planned.
fn hold_key(
    hwnd: isize,
    process: u32,
    plan: Plan,
    stopped_at: i64,
) -> Result<(Vec<i64>, Vec<i64>)> {
    let _priority = Priority::raise(THREAD_PRIORITY_HIGHEST);
    let mut key = HeldKey::new(hwnd, process);
    let (mut presses, mut delays) = (Vec::new(), Vec::new());
    let mut random = 0x9e37_79b9_7f4a_7c15u64;
    let mut due = clock::now();
    while let Some(interval) = plan.key_interval
        && due < stopped_at
    {
        clock::sleep_until(due);
        let posted_at = key.press().context("pressing the key")?;
        presses.push(posted_at);
        delays.push(posted_at - due);
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        let share = (random >> 32) as f64 / f64::from(u32::MAX) * 2. - 1.;
        due += clock::ticks(interval) + (clock::ticks(plan.key_jitter) as f64 * share) as i64;
    }
    key.release()?;
    Ok((presses, delays))
}

fn record_vblanks(output: &Output, stop: &AtomicBool) -> Vec<i64> {
    let _priority = Priority::raise(THREAD_PRIORITY_TIME_CRITICAL);
    let mut vblanks = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: plain COM call on a live object.
        if unsafe { output.0.WaitForVBlank() }.is_err() {
            // The display is asleep. The recording shows it as missing refreshes.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        vblanks.push(clock::now());
    }
    vblanks
}

struct Output(IDXGIOutput);

// SAFETY: DXGI objects may be used from any thread.
unsafe impl Send for Output {}
// SAFETY: as above.
unsafe impl Sync for Output {}

/// Keeps the display on and the PC awake while it exists.
struct KeepDisplayOn;

impl KeepDisplayOn {
    fn new() -> Self {
        // SAFETY: no pointers. The request ends with this thread at the latest.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)
        };
        Self
    }
}

impl Drop for KeepDisplayOn {
    fn drop(&mut self) {
        // SAFETY: no pointers. Clears the request made above.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Runs all threads of this program before others. With only the recording threads raised, the
/// capture now and then got stuck in graphics calls for up to 70 ms and missed updates.
struct ProcessPriority;

impl ProcessPriority {
    fn raise() -> Self {
        Self::set(HIGH_PRIORITY_CLASS);
        Self
    }

    fn set(class: PROCESS_CREATION_FLAGS) {
        // SAFETY: the pseudo handle of the current process is always valid. These classes need no
        // special rights.
        let _ = unsafe { SetPriorityClass(GetCurrentProcess(), class) };
    }
}

impl Drop for ProcessPriority {
    fn drop(&mut self) {
        Self::set(NORMAL_PRIORITY_CLASS);
    }
}

/// Runs the current thread before others, so that a busy PC delays the recording less.
struct Priority;

impl Priority {
    fn raise(priority: THREAD_PRIORITY) -> Self {
        // SAFETY: the pseudo handle of the current thread is always valid.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), priority) };
        Self
    }
}

impl Drop for Priority {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
    }
}
