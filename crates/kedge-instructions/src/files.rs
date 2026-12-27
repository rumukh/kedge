//! Looks at files that anyone may have changed. Anything can be wrong with them.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// How long to wait for files that another program has locked, all of them together. Virus scanners
/// and editors do that for a moment. Going without instructions would be worse than waiting.
const PATIENCE: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(5);

/// More than anyone needs, and it ends circles.
const LONGEST_CHAIN: usize = 5;

/// The start of a file, or `None` if there's no such file. The error is a sentence for the user.
pub type Start = Result<Option<Vec<u8>>, String>;

#[derive(Clone, Copy)]
pub struct Files {
    until: Instant,
}

impl Files {
    pub fn new() -> Self {
        Self {
            until: Instant::now() + PATIENCE,
        }
    }

    /// Reads the first `most` bytes of each file.
    ///
    /// On Windows, a small file takes about 0.1 ms, twenty times as long as on Linux. So if there
    /// are many, some threads help.
    pub fn read_all(self, paths: Vec<PathBuf>, most: usize) -> Vec<(PathBuf, Start)> {
        const WORTH_A_THREAD: usize = 16;
        const MOST_HELPERS: usize = 3;

        let helpers = match cfg!(windows) {
            true => (paths.len() / WORTH_A_THREAD).min(MOST_HELPERS),
            false => 0,
        };
        let paths: Arc<[PathBuf]> = paths.into();
        let next = Arc::new(AtomicUsize::new(0));
        let (sender, results) = mpsc::channel();
        let work = {
            let paths = Arc::clone(&paths);
            move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(index) else {
                        return;
                    };
                    let _ = sender.send((index, self.read(path, most)));
                }
            }
        };
        for _ in 0..helpers {
            // If there's no thread to be had, the others do its part.
            let _ = thread::Builder::new().spawn(work.clone());
        }
        work();
        drop(work);
        // On a busy computer, some helpers only start now. They find nothing to do, and nobody
        // waits for them.
        let mut results: Vec<_> = results.iter().take(paths.len()).collect();
        results.sort_by_key(|(index, _)| *index);
        let results = results.into_iter();
        results
            .map(|(index, start)| (paths[index].clone(), start))
            .collect()
    }

    /// Reads the first `most` bytes of a file.
    pub fn read(&self, path: &Path, most: usize) -> Start {
        let Some(mut content) = self.read_this(path, most)? else {
            return Ok(None);
        };
        // Git on Windows usually can't make links. It writes files that contain the path instead.
        let mut path = path.to_owned();
        for _ in 0..LONGEST_CHAIN {
            let Some(target) = target(&path, &content) else {
                break;
            };
            let Ok(Some(behind)) = self.read_this(&target, most) else {
                break;
            };
            (path, content) = (target, behind);
        }
        Ok(Some(content))
    }

    fn read_this(&self, path: &Path, most: usize) -> Start {
        let problem = loop {
            match start(path, most) {
                Ok(start) => return Ok(Some(start)),
                Err(problem) if is_locked(&problem) && Instant::now() < self.until => {
                    thread::sleep(PAUSE);
                }
                Err(problem) => break problem,
            }
        };
        Err(match problem.kind() {
            _ if is_missing(&problem) => {
                if fs::symlink_metadata(path).is_err() {
                    return Ok(None);
                }
                "It's a link that leads nowhere.".into()
            }
            _ if path.is_dir() => "It's a folder.".into(),
            _ if is_locked(&problem) => "Another program has locked it.".into(),
            io::ErrorKind::PermissionDenied => "Kedge isn't allowed to read it.".into(),
            _ => format!("It can't be read: {problem}."),
        })
    }
}

/// The folders in a folder, sorted by name. Links are among them, because they may lead to one. The
/// error is a sentence for the user.
pub fn folders(path: &Path) -> Result<Vec<PathBuf>, String> {
    let list = || {
        let mut folders = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if !entry.file_type().is_ok_and(|it| it.is_file()) {
                folders.push(entry.path());
            }
        }
        folders.sort();
        Ok(folders)
    };
    list().or_else(|problem: io::Error| match problem.kind() {
        _ if is_missing(&problem) => Ok(Vec::new()),
        io::ErrorKind::PermissionDenied => Err("Kedge isn't allowed to open it.".into()),
        _ => Err(format!("It can't be opened: {problem}.")),
    })
}

fn start(path: &Path, most: usize) -> io::Result<Vec<u8>> {
    // Opening a named pipe would wait for someone to write to it, so look first. On Windows a pipe
    // can't have such a name, and looking takes as long as reading.
    if cfg!(unix) && !fs::metadata(path)?.is_file() {
        return Err(io::Error::other("it isn't an ordinary file"));
    }
    let mut start = Vec::with_capacity(most.min(16 * 1024));
    File::open(path)?
        .take(most as u64)
        .read_to_end(&mut start)?;
    Ok(start)
}

/// Where a link leads if this is one that Git has written as a file.
fn target(path: &Path, content: &[u8]) -> Option<PathBuf> {
    let content = str::from_utf8(content).ok()?.trim();
    let is_line = !content.is_empty() && !content.contains('\n') && content.len() < 1_000;
    let target = Path::new(content);
    let mut parts = target.components();
    let is_absolute = parts.any(|part| matches!(part, Component::Prefix(_) | Component::RootDir));
    (is_line && !is_absolute).then_some(path.parent()?.join(target))
}

/// Whether a folder has something with this name, which can lead through other folders. For
/// folders that nobody trusts: it doesn't follow links, because they could lead anywhere, even to
/// another computer.
pub fn is_there(folder: &Path, name: &str) -> bool {
    let mut path = folder.to_owned();
    let mut parts = Path::new(name).iter().peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        let is_folder = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata.is_dir(),
            Err(_) => return false,
        };
        if parts.peek().is_some() && !is_folder {
            return false;
        }
    }
    true
}

/// Something in a folder. `name` has slashes, but Windows shows paths with backslashes.
pub fn inside(folder: &Path, name: &str) -> PathBuf {
    folder.join(Path::new(name).iter().collect::<PathBuf>())
}

/// Also if a file is in the place of a folder.
fn is_missing(problem: &io::Error) -> bool {
    matches!(
        problem.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn is_locked(problem: &io::Error) -> bool {
    // Another program has the file open, or a part of it, and doesn't share it.
    cfg!(windows) && matches!(problem.raw_os_error(), Some(32 | 33))
}

#[cfg(all(test, windows))]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;

    #[test]
    fn a_locked_file_is_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        fs::write(&path, "rules").unwrap();
        let mut options = File::options();
        // Nobody else may do anything with it in the meantime.
        let locked = options.read(true).share_mode(0).open(&path).unwrap();

        let until = Instant::now();
        let problem = Err("Another program has locked it.".into());
        assert_eq!(Files { until }.read(&path, 10), problem);

        let until = until + Duration::from_secs(60);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                drop(locked);
            });
            assert_eq!(Files { until }.read(&path, 10), Ok(Some(b"rules".into())));
        });
    }
}
