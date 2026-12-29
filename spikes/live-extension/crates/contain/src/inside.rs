//! For the program on the inside: ends quickly and says why.
//!
//! On Windows, a program that aborts is held by Windows Error Reporting for up to 20 seconds while
//! it writes a crash report. Meanwhile the host can't tell a crash from slow work.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};

use crate::platform;

/// The process ran out of memory.
pub const OUT_OF_MEMORY: i32 = 86;
/// Sepulkit's own code in the process panicked.
pub const PANICKED: i32 = 87;

/// Has to be the first thing the program does.
pub fn settle_in() {
    platform::settle_in();
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        print(panic);
        platform::exit_now(PANICKED);
    }));
}

/// Call it once every thread the program needs is running. After that it can't start another thread
/// or program.
pub fn start_nothing_more() {
    platform::start_nothing_more();
}

/// Ends the process when memory runs out, where the standard allocator would abort it.
/// Set it as the program's `#[global_allocator]`.
#[derive(Debug)]
pub struct Allocator;

impl Allocator {
    fn check(memory: *mut u8) -> *mut u8 {
        if memory.is_null() {
            platform::exit_now(OUT_OF_MEMORY);
        }
        memory
    }
}

// SAFETY: every call goes to the system allocator unchanged. The only addition is that a failed
// allocation ends the process instead of returning.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the same promises the system allocator asks for.
        Self::check(unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        Self::check(unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as in `alloc`.
        Self::check(unsafe { System.realloc(memory, layout, size) })
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        // SAFETY: as in `alloc`.
        unsafe { System.dealloc(memory, layout) }
    }
}
