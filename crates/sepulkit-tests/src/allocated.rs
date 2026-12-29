//! How much memory a program has allocated and not given back, to the byte.
//!
//! What the system says about a process is something else: allocators keep what's free again for the
//! next time, and that counts, too. So this says whether something is lost, and the system says
//! what it means for the computer.

// Rust has no safe way to do this.
#![allow(unsafe_code)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    env, fs,
    path::PathBuf,
    ptr,
    sync::atomic::{AtomicIsize, Ordering},
    thread,
    time::Duration,
};

/// The name of a file. Each time that somebody deletes it, a program with this variable writes it
/// again and says there how much it has allocated: first the program itself, and then SQLite.
pub const ALLOCATED: &str = "SEPULKIT_TEST_ALLOCATED";

/// Every program with this library in it counts.
#[global_allocator]
static COUNTER: Counter = Counter;

struct Counter;

const PLACES: usize = 64;

/// If all threads counted in the same place, they'd wait for each other.
static COUNTS: [Count; PLACES] = [const { Count(AtomicIsize::new(0)) }; PLACES];

#[repr(align(64))]
struct Count(AtomicIsize);

fn count(bytes: isize) {
    // Every thread has a stack of its own. The number spreads them over all places.
    let here = 0_u8;
    let thread = ptr::from_ref(&here).addr() as u64 >> 16;
    let place = thread.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32;
    let count = &COUNTS[place as usize % PLACES];
    count.0.fetch_add(bytes, Ordering::Relaxed);
}

// SAFETY: Every call goes to the system's allocator unchanged. This only counts.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: The caller keeps the same promises that the system's allocator asks for.
        let memory = unsafe { System.alloc(layout) };
        if !memory.is_null() {
            count(layout.size() as isize);
        }
        memory
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: As in `alloc`.
        let memory = unsafe { System.alloc_zeroed(layout) };
        if !memory.is_null() {
            count(layout.size() as isize);
        }
        memory
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: As in `alloc`.
        let memory = unsafe { System.realloc(memory, layout, size) };
        if !memory.is_null() {
            count(size as isize - layout.size() as isize);
        }
        memory
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        // SAFETY: As in `alloc`.
        unsafe { System.dealloc(memory, layout) };
        count(-(layout.size() as isize));
    }
}

/// In bytes. C libraries have allocators of their own, so what they have isn't in here.
pub fn allocated() -> u64 {
    let counts = COUNTS.iter().map(|count| count.0.load(Ordering::Relaxed));
    u64::try_from(counts.sum::<isize>()).unwrap_or(0)
}

/// The same for SQLite, which is the largest of them.
fn allocated_by_sqlite() -> u64 {
    // SAFETY: It only reads a number, also in a program that has never used SQLite.
    let bytes = unsafe { rusqlite::ffi::sqlite3_memory_used() };
    u64::try_from(bytes).unwrap_or(0)
}

/// Does what [`ALLOCATED`] says, for as long as the program runs.
pub fn tell_if_wanted() {
    let Some(file) = env::var_os(ALLOCATED).map(PathBuf::from) else {
        return;
    };
    thread::spawn(move || {
        loop {
            if !file.exists() {
                let text = format!("{} {}", allocated(), allocated_by_sqlite());
                // If this doesn't work, it's still gone next time.
                let _ = fs::write(&file, text);
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_counts_until_it_is_given_back() {
        // Other tests allocate at the same time, but by far not as much.
        const MUCH: u64 = 100_000_000;
        let is_about = |more: u64, before: u64| {
            let now = allocated();
            assert!(
                now.abs_diff(before + more) < MUCH / 10,
                "{before} and {more} became {now}"
            );
        };
        let before = allocated();
        let mut all: Vec<u8> = Vec::with_capacity(MUCH as usize);
        is_about(MUCH, before);
        all.reserve_exact(2 * MUCH as usize);
        is_about(2 * MUCH, before);
        // Somebody else gives it back.
        thread::spawn(move || drop(all)).join().unwrap();
        is_about(0, before);
        let zeros = vec![0_u8; MUCH as usize];
        is_about(MUCH, before);
        drop(zeros);
        is_about(0, before);
    }
}
