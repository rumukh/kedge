//! The host's log.
//!
//! A thread of its own writes it. So a slow disk holds nobody up who only has something to say.

use std::{
    io::{self, Write},
    panic,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::Duration,
};

use sepulkit_contain::be_silent_if_ending;
use sepulkit_link::logs::{LogFile, USUAL, is_discreet};
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// In bytes.
const LARGEST: u64 = 10 * 1024 * 1024;

/// In lines. If even more pile up, they get lost.
const LONGEST_QUEUE: usize = 10_000;

const LONGEST_FLUSH: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub struct Log {
    queue: SyncSender<Entry>,
    lost: Arc<AtomicU64>,
}

enum Entry {
    Line(Vec<u8>),
    /// Somebody wants to know when everything before this is written.
    Flush(SyncSender<()>),
}

impl Log {
    /// From now on, everything that's traced and every panic goes into this folder.
    pub fn start(folder: &Path) -> io::Result<Self> {
        let mut file = LogFile::open(folder, "host", LARGEST)?;
        let (queue, entries) = sync_channel(LONGEST_QUEUE);
        let lost = Arc::new(AtomicU64::new(0));
        let log = Self {
            queue,
            lost: lost.clone(),
        };
        let write = move || {
            for entry in entries {
                match entry {
                    Entry::Line(line) => drop(file.write_all(&line)),
                    Entry::Flush(done) => drop(done.send(())),
                }
                let lost = lost.swap(0, Ordering::Relaxed);
                if lost > 0 {
                    let line = format!("{lost} lines are missing here, the disk was too slow\n");
                    let _ = file.write_all(line.as_bytes());
                }
            }
        };
        thread::Builder::new().name("log".into()).spawn(write)?;

        let filter = EnvFilter::try_from_env("SEPULKIT_LOG");
        let writer = log.clone();
        tracing_subscriber::fmt()
            .with_env_filter(filter.unwrap_or_else(|_| EnvFilter::new(USUAL)))
            .with_ansi(false)
            .with_target(false)
            .with_writer(move || writer.clone())
            .finish()
            .with(filter_fn(is_discreet))
            .try_init()
            .map_err(io::Error::other)?;
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |panic| {
            be_silent_if_ending();
            let thread = thread::current();
            let thread = thread.name().unwrap_or("without a name");
            tracing::error!(thread, "{panic}");
            before(panic);
        }));
        Ok(log)
    }

    /// Waits until everything is written, but not for long.
    pub fn flush(&self) {
        let (done, is_done) = sync_channel(1);
        if self.queue.try_send(Entry::Flush(done)).is_ok() {
            let _ = is_done.recv_timeout(LONGEST_FLUSH);
        }
    }
}

/// Gets one line at a time.
impl Write for Log {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if let Err(TrySendError::Full(_)) = self.queue.try_send(Entry::Line(line.to_vec())) {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
