//! Gives memory back to the system that the host doesn't need any more.
//!
//! Only Linux needs help with that. Its allocator keeps what's free for the next time, in up to eight
//! places for each processor. With pictures and long outputs in a few sessions at once, each of these
//! places gets as large as in its busiest moment, and stays like that. After half an hour of hard
//! work, a host had 300 MB, and needed 13 of them.
#![allow(unsafe_code)]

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
