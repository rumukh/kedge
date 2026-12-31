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

use crate::words::shown;

/// How long to wait for files that another program has locked, all of them together. Virus scanners
/// and editors do that for a moment. Going without instructions would be worse than waiting.
const PATIENCE: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(5);

/// How many files can lead to each other, and how many links one path can go through. That's more
/// than anyone needs, and it ends circles.
const LONGEST_CHAIN: usize = 5;
const MOST_LINKS: usize = 40;

/// A file with this many bytes or more isn't a link.
const LONGEST_LINK: usize = 1_000;

/// The instructions of a project for Claude Code.
pub const CLAUDE: &str = "CLAUDE.md";

/// The start of a file, or `None` if there's no such file. The error is a sentence for the user.
pub type Start = Result<Option<Vec<u8>>, String>;

/// Whose a file or folder is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// It may lead anywhere.
    User,
    /// It may only lead to folders that the user trusts.
    Project,
}

/// Reads what may get into the text. Everything has to come through this, because it checks where
/// links lead.
pub struct Files<'a> {
    reader: Reader,
    /// The real path of the project's topmost folder that the user trusts.
    project: Option<PathBuf>,
    is_trusted: &'a dyn Fn(&Path) -> bool,
}

impl<'a> Files<'a> {
    /// `project` is its topmost folder that the user trusts.
    pub fn new(project: Option<&Path>, is_trusted: &'a dyn Fn(&Path) -> bool) -> Self {
        Self {
            reader: Reader::new(),
            project: project.and_then(|folder| fs::canonicalize(folder).ok()),
            is_trusted,
        }
    }

    /// Reads the first `most` bytes of each file.
    pub fn read_all(&self, files: Vec<(PathBuf, Owner)>, most: usize) -> Vec<(PathBuf, Start)> {
        let reader = self.reader;
        let found = each(files, move |(path, owner)| {
            (path.clone(), *owner, reader.read(path, *owner, most))
        });
        let found = found.into_iter();
        found
            .map(|(path, owner, found)| {
                let found = self.checked(found, owner);
                (path, found.map(|found| found.map(|it| it.content)))
            })
            .collect()
    }

    /// Reads the first `most` bytes of a file.
    pub fn read(&self, path: &Path, owner: Owner, most: usize) -> Start {
        let found = self.checked(self.reader.read(path, owner, most), owner);
        found.map(|found| found.map(|it| it.content))
    }

    /// The same for a file of a project, together with the place where all of that really is.
    pub fn find(&self, path: &Path, most: usize) -> Result<Option<(PathBuf, Vec<u8>)>, String> {
        let found = self.checked(self.reader.trace(path, most), Owner::Project)?;
        Ok(found.and_then(|mut found| {
            let file = found.files.pop()?;
            Some((without_prefix(file), found.content))
        }))
    }

    fn checked(
        &self,
        found: Result<Option<Found>, String>,
        owner: Owner,
    ) -> Result<Option<Found>, String> {
        let found = found?;
        if owner == Owner::Project {
            for file in found.iter().flat_map(|found| &found.files) {
                self.check(file.parent().unwrap_or(file))?;
            }
        }
        Ok(found)
    }

    /// The folders in a folder, as [`folders`] finds them.
    pub fn folders(&self, path: &Path, owner: Owner) -> Result<Vec<PathBuf>, String> {
        let folders = folders(path)?;
        // Every file in there is checked, too. This is only so that the user doesn't hear about each
        // of them.
        if owner == Owner::Project
            && !folders.is_empty()
            && let Some(real) = self.reader.real(path)?
        {
            self.check(&real)?;
        }
        Ok(folders)
    }

    /// Whether a project may have something in this folder. The path has to be real.
    fn check(&self, folder: &Path) -> Result<(), String> {
        let project = self.project.as_ref();
        if project.is_some_and(|project| folder.starts_with(project)) {
            return Ok(());
        }
        let folder = without_prefix(folder.to_owned());
        match (self.is_trusted)(&folder) {
            true => Ok(()),
            false => Err(format!(
                "It leads to {}, which you don't trust.",
                shown(&folder)
            )),
        }
    }
}

/// Reads files wherever they lead.
#[derive(Clone, Copy)]
pub struct Reader {
    until: Instant,
}

/// What a file says.
struct Found {
    content: Vec<u8>,
    /// The real paths of the files that it's from: those that only lead to the next one, and the
    /// one that has the content. If that doesn't matter, there are none.
    files: Vec<PathBuf>,
}

impl Reader {
    pub fn new() -> Self {
        Self {
            until: Instant::now() + PATIENCE,
        }
    }

    fn read(self, path: &Path, owner: Owner, most: usize) -> Result<Option<Found>, String> {
        // The user's files can be anywhere, and it takes as long to find that out as to read them.
        if owner == Owner::User {
            let content = self.start(path, most)?;
            if content.as_ref().is_none_or(|it| link(path, it).is_none()) {
                let files = Vec::new();
                return Ok(content.map(|content| Found { content, files }));
            }
        }
        self.trace(path, most)
    }

    /// Reads a file and finds out where it is.
    fn trace(self, path: &Path, most: usize) -> Result<Option<Found>, String> {
        let Some(real) = self.real(path)? else {
            return Ok(None);
        };
        let Some(content) = self.start(&real, most)? else {
            return Ok(None);
        };
        let mut found = Found {
            content,
            files: vec![real],
        };
        // Git on Windows usually can't make links. It writes files that contain the path instead.
        for _ in 0..LONGEST_CHAIN {
            let Some(target) = found.target() else {
                break;
            };
            let Ok(Some(real)) = self.real(&target) else {
                break;
            };
            let Ok(Some(content)) = self.start(&real, most) else {
                break;
            };
            found.content = content;
            found.files.push(real);
        }
        Ok(Some(found))
    }

    /// All the paths that something has on its way through links: first `path` in `folder`, last the
    /// real one. `folder` has to be real, or empty if `path` is absolute.
    ///
    /// Whoever puts something else at one of these paths decides what's found in the end. That's
    /// also true if there's nothing yet.
    pub fn trail(self, folder: &Path, path: &Path) -> Vec<PathBuf> {
        let mut folder = folder.to_owned();
        let mut rest = path.to_owned();
        let mut trail = Vec::new();
        for _ in 0..MOST_LINKS {
            let mut path = folder.clone();
            rest.components().for_each(|part| push(&mut path, part));
            trail.push(path);
            match self.follow(&mut folder, &rest) {
                Some(next) => rest = next,
                None => break,
            }
        }
        trail
    }

    /// Goes along a path in a folder up to the first link. Then `folder` is the one that the link is
    /// in, and this returns the way on from there.
    fn follow(self, folder: &mut PathBuf, path: &Path) -> Option<PathBuf> {
        let mut parts = path.components();
        while let Some(part) = parts.next() {
            push(folder, part);
            if matches!(part, Component::Normal(_))
                && let Some(target) = self.target(folder)
            {
                folder.pop();
                return Some(target.components().chain(parts).collect());
            }
        }
        None
    }

    /// Where something leads if it's a link. One that Git has written as a file only leads to other
    /// files.
    fn target(self, path: &Path) -> Option<PathBuf> {
        let about = fs::symlink_metadata(path).ok()?;
        if about.is_symlink() {
            return fs::read_link(path).ok();
        }
        if !about.is_file() || about.len() >= LONGEST_LINK as u64 {
            return None;
        }
        let content = self.start(path, LONGEST_LINK).ok()??;
        let target = link(path, &content)?;
        (!path.parent()?.join(target).is_dir()).then(|| target.to_owned())
    }

    fn real(self, path: &Path) -> Result<Option<PathBuf>, String> {
        self.attempt(path, || fs::canonicalize(path))
    }

    fn start(self, path: &Path, most: usize) -> Start {
        self.attempt(path, || start(path, most))
    }

    fn attempt<T>(
        self,
        path: &Path,
        what: impl Fn() -> io::Result<T>,
    ) -> Result<Option<T>, String> {
        // How often to look again at something that has just been created.
        let mut looks = 3;
        let problem = loop {
            let problem = match what() {
                Ok(result) => return Ok(Some(result)),
                Err(problem) => problem,
            };
            if is_locked(&problem) && Instant::now() < self.until {
                thread::sleep(PAUSE);
                continue;
            }
            if !is_missing(&problem) {
                break problem;
            }
            match fs::symlink_metadata(path) {
                Err(_) => return Ok(None),
                Ok(found) if found.is_symlink() => {
                    return Err("It's a link that leads nowhere.".into());
                }
                Ok(_) if looks > 0 => looks -= 1,
                Ok(_) => break problem,
            }
        };
        Err(match problem.kind() {
            _ if path.is_dir() => "It's a folder.".into(),
            _ if is_locked(&problem) => "Another program has locked it.".into(),
            io::ErrorKind::PermissionDenied => "Sepulkit isn't allowed to read it.".into(),
            _ => format!("It can't be read: {problem}."),
        })
    }
}

impl Found {
    /// Where the last file leads if it's a link.
    fn target(&self) -> Option<PathBuf> {
        let file = self.files.last()?;
        Some(file.parent()?.join(link(file, &self.content)?))
    }
}

/// The path in a file that Git has written in place of a link. It's a relative one, and there's
/// nothing else in the file.
///
/// In a [`CLAUDE`], an `@` in front of a path stands for the content of that file. So if there's
/// nothing else in it, it's a link, too.
fn link<'a>(file: &Path, content: &'a [u8]) -> Option<&'a Path> {
    if content.len() >= LONGEST_LINK {
        return None;
    }
    let text = str::from_utf8(content).ok()?.trim();
    let is_claude = file
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case(CLAUDE));
    let text = match text.strip_prefix('@') {
        Some(path) if is_claude => path,
        _ => text,
    };
    let path = Path::new(text);
    // With `..` in the middle it's a sentence, such as `See ../README.md`. Windows would find that
    // file.
    let mut names = path
        .components()
        .skip_while(|part| matches!(part, Component::CurDir | Component::ParentDir));
    let is_link = !text.contains('\n')
        && path.file_name().is_some()
        && names.all(|part| matches!(part, Component::Normal(_)));
    is_link.then_some(path)
}

/// Adds a part to a path that has no links.
fn push(path: &mut PathBuf, part: Component) {
    match part {
        Component::ParentDir => {
            path.pop();
        }
        Component::CurDir => {}
        _ => path.push(part),
    }
}

/// Does the same with every item, and returns the results in the same order.
///
/// On Windows, it takes about 0.1 ms to open a file, twenty times as long as on Linux. So if there
/// are many, some threads help.
pub fn each<T, R>(items: Vec<T>, work: impl Fn(&T) -> R + Clone + Send + 'static) -> Vec<R>
where
    T: Send + Sync + 'static,
    R: Send + 'static,
{
    const WORTH_A_THREAD: usize = 16;
    const MOST_HELPERS: usize = 3;

    let count = items.len();
    let helpers = match cfg!(windows) {
        true => (count / WORTH_A_THREAD).min(MOST_HELPERS),
        false => 0,
    };
    let items: Arc<[T]> = items.into();
    let next = Arc::new(AtomicUsize::new(0));
    let (sender, results) = mpsc::channel();
    let work = move || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else {
                return;
            };
            let _ = sender.send((index, work(item)));
        }
    };
    for _ in 0..helpers {
        // If there's no thread to be had, the others do its part.
        let _ = thread::Builder::new().spawn(work.clone());
    }
    work();
    drop(work);
    // On a busy computer, some helpers only start now. They find nothing to do, and nobody waits
    // for them.
    let mut results: Vec<_> = results.iter().take(count).collect();
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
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
        io::ErrorKind::PermissionDenied => Err("Sepulkit isn't allowed to open it.".into()),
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

/// Windows returns real paths in a form such as `\\?\C:\folder`, which is only needed for very long
/// ones.
fn without_prefix(path: PathBuf) -> PathBuf {
    let short = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    match short {
        Some(short) if short.as_bytes().get(1) == Some(&b':') && short.len() < 260 => short.into(),
        _ => path,
    }
}

/// Whether a folder has something with this name, which can lead through other folders. Also for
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_can_appear_at_any_moment() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        let reader = Reader::new();
        // Somebody creates it, just after Sepulkit has seen that it's missing.
        let read = || {
            let found = fs::read(&path);
            if found.is_err() {
                fs::write(&path, "rules").unwrap();
            }
            found
        };
        assert_eq!(reader.attempt(&path, read), Ok(Some(b"rules".into())));

        // It's there, but nobody can open it. That must come to an end.
        let read = || Err::<(), _>(io::ErrorKind::NotFound.into());
        let problem = reader.attempt(&path, read).unwrap_err();
        assert!(problem.starts_with("It can't be read"), "{problem}");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        fs::write(&path, "rules").unwrap();
        let mut options = File::options();
        // Nobody else may do anything with it in the meantime.
        let locked = options.read(true).share_mode(0).open(&path).unwrap();

        let until = Instant::now();
        let problem = Err("Another program has locked it.".into());
        assert_eq!(Reader { until }.start(&path, 10), problem);

        let until = until + Duration::from_secs(60);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                drop(locked);
            });
            assert_eq!(Reader { until }.start(&path, 10), Ok(Some(b"rules".into())));
        });
    }
}
