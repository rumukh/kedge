//! What the main loop of a host is doing at this moment, readable from another thread.
//!
//! The supervisor needs this to tell a host that hangs from one that waits for a slow disk. Both look the same from
//! outside, but stopping the second one only does harm.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static WORKING_SINCE: AtomicU64 = AtomicU64::new(0);
static ON_DISK: AtomicBool = AtomicBool::new(false);
static STALL_MS: AtomicU64 = AtomicU64::new(0);

/// Milliseconds since the first call. Never 0, because that means "idle".
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Exists while the main loop handles one message.
pub struct Work;

impl Work {
    pub fn start() -> Work {
        WORKING_SINCE.store(clock(), Ordering::Relaxed);
        Work
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        WORKING_SINCE.store(0, Ordering::Relaxed);
    }
}

/// Exists while the main loop reads or writes a file.
pub struct Disk;

impl Disk {
    pub fn start() -> Disk {
        ON_DISK.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(STALL_MS.swap(0, Ordering::Relaxed)));
        Disk
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        ON_DISK.store(false, Ordering::Relaxed);
    }
}

/// Makes the disk look stuck for a while, once. For the test.
pub fn stall_disk(ms: u64) {
    STALL_MS.store(ms, Ordering::Relaxed);
}

/// For how long the main loop has been busy with the same thing, and whether it's waiting for the disk.
pub fn now() -> (u64, bool) {
    let since = WORKING_SINCE.load(Ordering::Relaxed);
    let busy = if since == 0 {
        0
    } else {
        clock().saturating_sub(since)
    };
    (busy, ON_DISK.load(Ordering::Relaxed))
}
