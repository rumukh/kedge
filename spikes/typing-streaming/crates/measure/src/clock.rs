//! The clock everything is measured with: `QueryPerformanceCounter`, which the compositor also
//! uses for its present times.

#![allow(unsafe_code)]

use std::{sync::LazyLock, time::Duration};

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static FREQUENCY: LazyLock<i64> = LazyLock::new(|| {
    let mut frequency = 0;
    // SAFETY: the pointer is valid for the call.
    unsafe { QueryPerformanceFrequency(&mut frequency) }.expect("every supported Windows has it");
    frequency
});

/// Ticks per second.
pub fn frequency() -> i64 {
    *FREQUENCY
}

pub fn now() -> i64 {
    let mut ticks = 0;
    // SAFETY: the pointer is valid for the call.
    unsafe { QueryPerformanceCounter(&mut ticks) }.expect("every supported Windows has it");
    ticks
}

pub fn ticks(duration: Duration) -> i64 {
    (duration.as_secs_f64() * frequency() as f64) as i64
}

pub fn millis(ticks: i64) -> f64 {
    ticks as f64 * 1000. / frequency() as f64
}

/// Sleeps until `deadline`. The standard library uses a high-resolution timer for this.
pub fn sleep_until(deadline: i64) {
    let left = deadline - now();
    if left > 0 {
        std::thread::sleep(Duration::from_secs_f64(left as f64 / frequency() as f64));
    }
}
