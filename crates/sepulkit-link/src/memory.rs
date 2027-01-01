//! Gives memory back to the system that a program doesn't need any more.
//!
//! Only Linux needs help with that. Its allocator keeps what's free for the next time, in up to eight
//! places for each processor. Each of these places gets as large as in its busiest moment, and stays
//! like that. After half an hour of hard work with pictures and long outputs, a host had 300 MB, and
//! needed 13 of them. After a few searches in a long conversation, the app had 100 MB, and needed 9.
#![allow(unsafe_code)]

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

const NEEDS_HELP: bool = cfg!(all(target_os = "linux", target_env = "gnu"));

/// Several things often go at the same time, such as a session and its conversation.
const PAUSE: Duration = Duration::from_secs(1);

/// Call this before there are other threads.
pub fn prepare() {
    // From this size on, everything goes back at once. Otherwise, the size would go up to 32 MB.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: This only sets a number, and there's no other thread yet.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024)
    };
}

/// Takes a few milliseconds, so don't call it while somebody waits.
pub fn give_back() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: This only touches what's free, and any thread may call it at any time.
    unsafe {
        libc::malloc_trim(0)
    };
}

/// Takes something large apart on another thread, because that takes a while. A moment later, the
/// system gets the memory back.
pub fn free<T: Send + 'static>(old: T) {
    static IS_COMING: AtomicBool = AtomicBool::new(false);
    let free = move || {
        drop(old);
        if NEEDS_HELP && !IS_COMING.swap(true, Ordering::Relaxed) {
            thread::sleep(PAUSE);
            IS_COMING.store(false, Ordering::Relaxed);
            give_back();
        }
    };
    // Without another thread, it happens right here.
    let _ = thread::Builder::new().name("free".into()).spawn(free);
}

#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
mod tests {
    use std::{fs, time::Instant};

    use super::*;

    /// In megabytes.
    fn used() -> u64 {
        let about = fs::read_to_string("/proc/self/status").unwrap();
        let own = about.lines().find(|line| line.starts_with("RssAnon:"));
        let kilobytes = own.unwrap().split_whitespace().nth(1).unwrap();
        kilobytes.parse::<u64>().unwrap() / 1_024
    }

    #[test]
    fn what_is_free_goes_back_to_the_system() {
        // What stays is everywhere in between. So the allocator can't give anything back by itself.
        let all = (0..200_000).map(|number| (number, vec![1_u8; 500]));
        let (stays, goes): (Vec<_>, Vec<_>) = all.partition(|(number, _)| number % 100 == 0);
        let before = used();
        assert!(before > 100, "{before} MB");
        free(goes);
        let start = Instant::now();
        // Of about 100 MB. But other tests are at work in the same program.
        while used() > before - 50 {
            assert!(start.elapsed() < Duration::from_secs(30), "{} MB", used());
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(stays.len(), 2_000);
    }
}
