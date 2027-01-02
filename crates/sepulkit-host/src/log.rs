//! The host's log.
//!
//! A thread of its own writes it. So a slow disk holds nobody up who only has something to say.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    panic,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::Duration,
};

use sepulkit_contain::be_silent_if_ending;
use sepulkit_link::logs::is_discreet;
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, layer::SubscriberExt as _, util::SubscriberInitExt as _,
};

/// In bytes. A full file is kept until the next one is full, too.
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
        fs::create_dir_all(folder)?;
        let mut file = LogFile::open(folder, LARGEST)?;
        let (queue, entries) = sync_channel(LONGEST_QUEUE);
        let lost = Arc::new(AtomicU64::new(0));
        let log = Self {
            queue,
            lost: lost.clone(),
        };
        let write = move || {
            for entry in entries {
                match entry {
                    Entry::Line(line) => file.write(&line),
                    Entry::Flush(done) => drop(done.send(())),
                }
                let lost = lost.swap(0, Ordering::Relaxed);
                if lost > 0 {
                    let line = format!("{lost} lines are missing here, the disk was too slow\n");
                    file.write(line.as_bytes());
                }
            }
        };
        thread::Builder::new().name("log".into()).spawn(write)?;

        let filter = EnvFilter::try_from_env("SEPULKIT_LOG");
        let writer = log.clone();
        tracing_subscriber::fmt()
            .with_env_filter(filter.unwrap_or_else(|_| EnvFilter::new("info")))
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

struct LogFile {
    folder: PathBuf,
    file: File,
    size: u64,
    largest: u64,
}

impl LogFile {
    fn open(folder: &Path, largest: u64) -> io::Result<Self> {
        let path = folder.join("host.log");
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(Self {
            folder: folder.to_owned(),
            size: file.metadata()?.len(),
            file,
            largest,
        })
    }

    fn write(&mut self, line: &[u8]) {
        if self.size > self.largest {
            // If that doesn't work, for example because someone has the file open, it grows on.
            self.size = 0;
            let old = self.folder.join("host.old.log");
            if fs::rename(self.folder.join("host.log"), old).is_ok()
                && let Ok(new) = Self::open(&self.folder, self.largest)
            {
                *self = new;
            }
        }
        // There's nobody to tell if this fails.
        if self.file.write_all(line).is_ok() {
            self.size += line.len() as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_makes_room_for_a_new_one() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str| fs::read_to_string(folder.path().join(name)).unwrap_or_default();
        fs::write(folder.path().join("host.log"), "from before\n").unwrap();
        let mut log = LogFile::open(folder.path(), 20).unwrap();

        log.write(b"the first one\n");
        assert_eq!(read("host.old.log"), "");
        log.write(b"the second one\n");
        assert_eq!(read("host.old.log"), "from before\nthe first one\n");
        assert_eq!(read("host.log"), "the second one\n");
        log.write(b"the third one\n");
        log.write(b"the fourth one\n");
        assert_eq!(read("host.old.log"), "the second one\nthe third one\n");
        assert_eq!(read("host.log"), "the fourth one\n");
    }
}
