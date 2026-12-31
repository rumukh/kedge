//! Reads files that belong to another program, without getting in its way.
//!
//! Copilot can write to its files at any moment, replace them or delete them. On Windows, a file
//! that someone has open can't be replaced by most programs, not even if every kind of sharing is
//! allowed. The other program gets an error, and maybe loses what it wanted to save. So:
//!
//! - A file is only open while a piece of it is being read, and never more than one at a time.
//! - In that time, Windows tells us when someone else needs the file, and lets them wait until we
//!   have closed it. That's never longer than it takes to read [`SLICE`] bytes. See
//!   [`windows::Guard`].
//! - Then we wait for a moment, so that they get it before we open it again.
//! - Nothing is ever locked, and we ask for nothing but reading.
//!
//! In a test with two threads that did nothing but read, this made the difference between 73% and
//! none of the replacements failing.

#[cfg(windows)]
mod windows;

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use crate::priority::Hurry;

/// How much is read at once before looking whether someone else needs the file.
const SLICE: usize = 1024 * 1024;

/// How long we stay away from all files after someone needed one.
const COURTESY: Duration = Duration::from_millis(20);

/// How long a file may be in use by someone who doesn't share it.
const PATIENCE: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_millis(5);

/// Held while a file is open.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Reads from this place on until the buffer is full or the file ends. Returns how much it was,
/// and how long the file is now.
pub(crate) fn read_at(path: &Path, offset: u64, buffer: &mut [u8]) -> io::Result<(usize, u64)> {
    let mut read = 0;
    loop {
        let rest = &mut buffer[read..];
        let (more, length) = patiently(|| read_some(path, offset + read as u64, rest))?;
        read += more;
        // Otherwise it was only interrupted.
        if more == 0 || read == buffer.len() || offset + read as u64 >= length {
            return Ok((read, length));
        }
    }
}

/// Reads a small file as a whole. Fails if it has more than `most` bytes.
pub(crate) fn read_small(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    loop {
        let start = content.len();
        content.resize(start * 2 + 8 * 1024, 0);
        let (read, length) = read_at(path, start as u64, &mut content[start..])?;
        content.truncate(start + read);
        if length > most {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "it's too large",
            ));
        }
        if content.len() as u64 >= length || read == 0 {
            return Ok(content);
        }
    }
}

fn read_some(path: &Path, offset: u64, buffer: &mut [u8]) -> io::Result<(usize, u64)> {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    // Someone could be waiting for this file any moment.
    let _hurry = Hurry::new();
    #[cfg(windows)]
    let (guard, mut file) = windows::open(path)?;
    #[cfg(windows)]
    let is_wanted = || guard.as_ref().is_some_and(windows::Guard::is_wanted);
    #[cfg(not(windows))]
    let mut file = open(path)?;
    #[cfg(not(windows))]
    let is_wanted = || false;

    let length = file.metadata()?.len();
    let mut read = 0;
    if offset < length {
        file.seek(SeekFrom::Start(offset))?;
        for slice in buffer.chunks_mut(SLICE) {
            let more = read_full(&mut file, slice)?;
            read += more;
            if more < slice.len() || is_wanted() {
                break;
            }
        }
    }
    let is_wanted = is_wanted();
    drop(file);
    #[cfg(windows)]
    drop(guard);
    if is_wanted {
        thread::sleep(COURTESY);
    }
    Ok((read, length))
}

/// Opening a named pipe would wait for someone to write to it, and everyone else waits for their turn.
/// On Windows, a pipe can't have such a name.
#[cfg(not(windows))]
fn open(path: &Path) -> io::Result<File> {
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("it isn't an ordinary file"));
    }
    File::open(path)
}

fn read_full(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut read = 0;
    while read < buffer.len() {
        match file.read(&mut buffer[read..]) {
            Ok(0) => break,
            Ok(more) => read += more,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(read)
}

fn patiently<T>(mut read: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    /// Another program has the file open and doesn't share it, or has locked this part.
    const IN_USE: [i32; 2] = [32, 33];
    let is_in_use = |error: &io::Error| {
        let code = error.raw_os_error();
        cfg!(windows) && code.is_some_and(|code| IN_USE.contains(&code))
    };
    let start = Instant::now();
    loop {
        match read() {
            Err(error) if is_in_use(&error) && start.elapsed() < PATIENCE => thread::sleep(PAUSE),
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_pipe_holds_nobody_up() {
        let folder = tempfile::tempdir().unwrap();
        let pipe = folder.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let (say, hear) = std::sync::mpsc::channel();
        thread::spawn(move || say.send(read_small(&pipe, 10).is_err()));
        let is_refused = hear.recv_timeout(Duration::from_secs(10));
        assert!(is_refused.expect("it waits"));
    }

    #[test]
    fn pieces_and_small_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        let content: Vec<u8> = (0..3 * SLICE + 7).map(|byte| byte as u8).collect();
        fs::write(&path, &content).unwrap();
        let length = content.len() as u64;

        let mut buffer = vec![0; 2 * SLICE];
        assert_eq!(read_at(&path, 5, &mut buffer).unwrap(), (2 * SLICE, length));
        assert_eq!(buffer, content[5..][..2 * SLICE]);
        let rest = SLICE + 2;
        let end = read_at(&path, 5 + 2 * SLICE as u64, &mut buffer).unwrap();
        assert_eq!(end, (rest, length));
        assert_eq!(buffer[..rest], content[5 + 2 * SLICE..]);
        assert_eq!(read_at(&path, length, &mut buffer).unwrap(), (0, length));
        assert_eq!(read_at(&path, 1 << 40, &mut buffer).unwrap(), (0, length));

        assert_eq!(read_small(&path, length).unwrap(), content);
        let error = read_small(&path, length - 1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        fs::write(&path, "").unwrap();
        assert!(read_small(&path, 10).unwrap().is_empty());
        let missing = read_small(&folder.path().join("b"), 10).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    /// Most programs replace a file with a call that fails while someone has the file open.
    #[cfg(windows)]
    #[test]
    fn others_can_replace_a_file_that_we_read() {
        use std::sync::atomic::{AtomicBool, Ordering};

        const TIMES: usize = 200;
        let folder = tempfile::tempdir().unwrap();
        let (path, new) = (folder.path().join("a"), folder.path().join("b"));
        let contents = [b"x", b"y"].map(|byte| byte.repeat(100_000));
        fs::write(&path, &contents[0]).unwrap();
        let is_done = AtomicBool::new(false);
        let failed = thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while !is_done.load(Ordering::Relaxed) {
                        let read = read_small(&path, 1_000_000).unwrap();
                        // It may get replaced between two pieces, but not within one.
                        assert_eq!(read.len(), 100_000);
                        assert!(
                            contents
                                .iter()
                                .any(|content| content[..8_000] == read[..8_000])
                        );
                    }
                });
            }
            let results = (0..TIMES).map(|time| {
                fs::write(&new, &contents[time % 2]).unwrap();
                windows::replace_like_most_programs(&new, &path)
            });
            let failed = results.filter(|result| result.is_err()).count();
            is_done.store(true, Ordering::Relaxed);
            failed
        });
        // Virus scanners get in the way now and then, too. Without the guard, most of them fail.
        assert!(failed < TIMES / 5, "{failed} of {TIMES} failed");
    }
}
