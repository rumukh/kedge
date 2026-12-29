//! How important a thread is to the system.

/// As long as this exists, the thread goes before most others. Only for moments in which someone
/// waits for it.
///
/// On a busy computer, a thread that has used up its time can wait for hundreds of milliseconds
/// until it's its turn again. On Unix, this has no effect, because it takes special rights there.
pub(crate) struct Hurry(system::Before);

impl Hurry {
    pub fn new() -> Self {
        Self(system::hurry())
    }
}

impl Drop for Hurry {
    fn drop(&mut self) {
        system::go_back(self.0);
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    };

    pub type Before = Option<i32>;

    pub fn hurry() -> Before {
        // SAFETY: both only read or change a number of the thread that calls them.
        unsafe {
            let before = GetThreadPriority(GetCurrentThread());
            if before >= THREAD_PRIORITY_ABOVE_NORMAL {
                return None;
            }
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            Some(before)
        }
    }

    pub fn go_back(before: Before) {
        if let Some(before) = before {
            // SAFETY: this only changes a number of the thread that calls it.
            unsafe { SetThreadPriority(GetCurrentThread(), before) };
        }
    }
}

#[cfg(not(windows))]
mod system {
    pub type Before = Option<i32>;

    pub fn hurry() -> Before {
        None
    }

    pub fn go_back(_: Before) {}
}
