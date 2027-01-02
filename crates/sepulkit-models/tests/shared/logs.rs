//! Watches everything that Sepulkit and all libraries log during the tests, down to the smallest
//! detail.

use std::{
    io,
    sync::{
        Once,
        atomic::{AtomicUsize, Ordering},
    },
};

use tracing::Level;

/// From now on, whoever logs a token panics.
pub fn watch() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing_subscriber::fmt()
            .with_max_level(Level::TRACE)
            .with_writer(|| Watch)
            .init();
    });
}

/// How much was logged so far.
pub fn lines() -> usize {
    LINES.load(Ordering::Relaxed)
}

static LINES: AtomicUsize = AtomicUsize::new(0);

struct Watch;

impl io::Write for Watch {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(line);
        for secret in ["gho_", "ghu_", "github_pat_", "sk-ant-", "sk-or-", "Bearer"] {
            assert!(!text.contains(secret), "{secret} was logged");
        }
        LINES.fetch_add(1, Ordering::Relaxed);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
