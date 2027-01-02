//! A project on the disk, with the real Git.
//!
//! All of this blocks, but another thread can [stop](Stop) it at any time. That's important: on Windows, no folder can be
//! renamed while somebody else reads in it. So whoever looks has to make way for everybody else.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{self, File as RealFile, Metadata},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError, TryLockError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

use sepulkit_contain::{Family, Priority};
use sepulkit_core::time::Timestamp;
use sepulkit_paths::{self as paths, git};

use crate::{
    caches::{has_just_come, is_compiled, without_caches},
    look::{Commit, Name, OnDisk, Project, Status, Times, Written, path_of},
    rules::Blind,
    state::{File, LARGEST_TEXT, State, is_address},
    system,
};

/// Larger files aren't read. Their size and their time have to do.
const LARGEST: u64 = 32 << 20;

/// So much is read in one look at most. After that, it's the same for all others.
const MOST_BYTES: u64 = 100 << 20;
const MOST_FILES: usize = 3_000;

/// If a file was written so short before somebody has read it, the next change may not give it another time.
const TOO_NEW: Duration = Duration::from_millis(100);

/// Makes a command out of nothing but Git. It decides which one that is, and with which variables.
pub type Git = Arc<dyn Fn() -> Command + Send + Sync>;

/// What Git has checked out on this computer.
pub struct Checkout {
    top: PathBuf,
    git: Git,
    stop: Stop,
    /// How much it may still read in this look.
    bytes: u64,
    files: usize,
}

#[derive(Debug)]
pub enum Problem {
    /// Somebody else needs the files now.
    Stopped,
    /// In words for a log.
    Failed(String),
}

/// What Git knows about a file apart from its content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    /// Everybody can run it.
    Program,
    /// A link, or another repository.
    Other,
}

/// Stops whoever looks. They've let go of everything as soon as they return.
#[derive(Clone, Default)]
pub struct Stop(Arc<Looking>);

#[derive(Default)]
struct Looking {
    has_to_stop: AtomicBool,
    /// Locked as long as somebody starts it.
    git: Mutex<Option<Family>>,
}

type Pipes = (Option<ChildStdin>, Option<ChildStdout>, Option<ChildStderr>);

impl Stop {
    fn git(&self) -> MutexGuard<'_, Option<Family>> {
        self.0.git.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for nothing, also not for a Git that's just being started. On a busy computer, that can take seconds.
    pub fn stop(&self) {
        self.0.has_to_stop.store(true, Ordering::SeqCst);
        let mut git = match self.0.git.try_lock() {
            Ok(git) => git,
            Err(TryLockError::Poisoned(git)) => git.into_inner(),
            // Whoever starts it finds out right after that.
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(git) = &mut *git {
            git.end();
        }
    }

    fn check(&self) -> Result<(), Problem> {
        match self.0.has_to_stop.load(Ordering::SeqCst) {
            true => Err(Problem::Stopped),
            false => Ok(()),
        }
    }

    /// Starts a Git that [`Self::stop`] can end.
    fn start(
        &self,
        start: impl FnOnce() -> io::Result<Family>,
    ) -> Result<io::Result<Pipes>, Problem> {
        let mut git = self.git();
        self.check()?;
        let started = start().map(|started| git.insert(started).pipes());
        drop(git);
        // Whoever has stopped it by now didn't wait for this.
        if self.check().is_err() {
            self.stop();
        }
        Ok(started)
    }
}

impl Checkout {
    /// The one that a folder is in.
    pub fn of(folder: &Path, git: Git, stop: Stop) -> Result<Self, Blind> {
        let folder = paths::real(folder).map_err(|_| Blind::NoRepository)?;
        if system::is_remote(&folder) {
            return Err(Blind::FarAway);
        }
        let top = paths::checkout(&folder).ok_or(Blind::NoRepository)?;
        let (top, program) = (top.to_owned(), git());
        if !git::is_real(&program) {
            return Err(Blind::Failed);
        }
        git::reading(program, &top).ok_or(Blind::Settings)?;
        Ok(Self {
            top,
            git,
            stop,
            bytes: MOST_BYTES,
            files: MOST_FILES,
        })
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    fn path(&self, name: &str) -> PathBuf {
        path_of(name, &self.top)
    }

    /// Asks Git, and passes on its answer while that comes.
    fn ask(
        &self,
        arguments: &[&str],
        input: &[u8],
        read: &mut dyn FnMut(&mut ChildStdout) -> io::Result<()>,
    ) -> Result<(), Problem> {
        let failed = |problem: &dyn fmt::Display| {
            let verb = arguments.first().unwrap_or(&"");
            Problem::Failed(format!("git {verb}: {problem}"))
        };
        // Its settings may have changed since the last time.
        let git = git::reading((self.git)(), &self.top);
        let (mut git, _held) = git.ok_or_else(|| failed(&"its repository has strange settings"))?;
        // Otherwise, it could load a file of any size from another computer.
        git.env("GIT_LFS_SKIP_SMUDGE", "1");
        let stdin = if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        };
        git.args(arguments).stdin(stdin);
        git.stdout(Stdio::piped()).stderr(Stdio::piped());
        let started = self.stop.start(|| Family::spawn(git, Priority::Low))?;
        let (given, output, complaints) = started.map_err(|problem| failed(&problem))?;
        let (has_read, why) = thread::scope(|scope| {
            if let Some(mut given) = given {
                // It may answer before it has heard everything.
                scope.spawn(move || _ = given.write_all(input));
            }
            let why = scope.spawn(|| complaints.map(first_complaint).unwrap_or_default());
            // Dropping its output ends it, if nobody wants to know the rest.
            let has_read = output.map_or(Ok(()), |mut output| read(&mut output));
            (has_read, why.join().unwrap_or_default())
        });
        let git = self.stop.git().take();
        let ended = git.map(|mut git| git.wait());
        self.stop.check()?;
        match (has_read, ended) {
            (Err(problem), _) | (_, Some(Err(problem))) => Err(failed(&problem)),
            (_, Some(Ok(status))) if !status.success() => {
                Err(failed(&format_args!("{status}: {why}")))
            }
            (Ok(()), _) => Ok(()),
        }
    }

    /// The same for a list of names.
    fn ask_for_names(&self, arguments: &[&str]) -> Result<Vec<u8>, Problem> {
        let mut answer = Vec::new();
        self.ask(arguments, &[], &mut |output| {
            output.read_to_end(&mut answer).map(drop)
        })?;
        Ok(answer)
    }
    fn read(&mut self, name: &str, known: Option<&OnDisk>) -> OnDisk {
        let path = self.path(name);
        let about = match fs::symlink_metadata(&path) {
            Ok(about) if !about.is_dir() => about,
            _ => return OnDisk::default(),
        };
        let (size, written) = (about.len(), written(&about));
        if let Some(known) = known
            && known.state.is_some()
            && (known.size, known.written) == (size, written)
            && !known.is_too_new
        {
            return known.clone();
        }
        let is_link = about.is_symlink();
        let may_read = size <= LARGEST && size <= self.bytes && self.files > 0;
        let bytes = match is_link {
            // What counts is where it leads.
            true => fs::read_link(&path)
                .ok()
                .map(|it| it.to_string_lossy().into_owned().into()),
            false => may_read.then(|| contents(&path, size)).flatten(),
        };
        let now = SystemTime::now();
        let age = about.modified().ok().map(|at| now.duration_since(at));
        let file = match bytes {
            Some(bytes) => {
                self.bytes = self.bytes.saturating_sub(bytes.len() as u64);
                self.files -= 1;
                File {
                    is_link,
                    ..File::on_disk(&bytes)
                }
            }
            None => File {
                stamp: Some((size, written.unwrap_or_default())),
                ..File::default()
            },
        };
        OnDisk {
            state: Some(file),
            size,
            written,
            is_too_new: !matches!(age, Some(Ok(age)) if age > TOO_NEW),
        }
    }

    /// What kind of file this is in a commit. `None` if it isn't there.
    pub fn kind(&self, commit: &str, name: &str) -> Result<Option<Kind>, Problem> {
        let name = format!(":(top,literal){name}");
        let answer = self.ask_for_names(&["ls-tree", "-z", commit, "--", &name])?;
        let mode = answer.split(|byte| *byte == b' ').next();
        Ok(match mode {
            Some(b"100644" | b"100664") => Some(Kind::File),
            Some(b"100755") => Some(Kind::Program),
            Some(b"" | b"040000") | None => None,
            _ => Some(Kind::Other),
        })
    }

    /// The same file as Git writes it to the disk, for example with other ends of lines. `None` if it's too large, or if
    /// Git doesn't have it itself.
    pub fn as_written(&self, commit: &str, name: &str) -> Result<Option<Vec<u8>>, Problem> {
        let mut bytes = Vec::new();
        let address = format!("{commit}:{name}");
        self.ask(&["cat-file", "--filters", &address], &[], &mut |output| {
            output.take(LARGEST + 1).read_to_end(&mut bytes).map(drop)
        })?;
        Ok((bytes.len() as u64 <= LARGEST && !is_address(&bytes)).then_some(bytes))
    }

    /// All files that Git knows.
    fn known_files(&self) -> Result<Vec<String>, Problem> {
        let answer = self.ask_for_names(&["ls-files", "-z"])?;
        let names = names(&answer).filter(|name| !is_compiled(name));
        Ok(names.map(str::to_owned).collect())
    }
}

/// The first line of what Git says about its problem, for the log. It goes on until Git is done, or else Git would wait.
fn first_complaint(mut from: impl Read) -> String {
    const LONGEST: u64 = 2_000;
    let mut text = Vec::new();
    let _ = from.by_ref().take(LONGEST).read_to_end(&mut text);
    let _ = io::copy(&mut from, &mut io::sink());
    let text = String::from_utf8_lossy(&text);
    text.lines().next().unwrap_or_default().into()
}

/// `None` if that's not possible at the moment.
fn contents(path: &Path, size: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(usize::try_from(size).ok()? + 1);
    // It may still grow.
    let file = RealFile::open(path).ok()?;
    file.take(LARGEST + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LARGEST).then_some(bytes)
}

fn written(about: &Metadata) -> Option<Timestamp> {
    about.modified().ok().map(Timestamp::from)
}

/// Those that are text. Others can't be shown anyway.
fn names(answer: &[u8]) -> impl Iterator<Item = &str> {
    let all = answer.split(|byte| *byte == 0);
    all.filter_map(|name| str::from_utf8(name).ok())
        .filter(|name| !name.is_empty())
}

/// All folders that a file is in, up to the top.
fn folders_of(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(name);
    std::iter::from_fn(move || {
        let name = rest?;
        rest = (!name.is_empty()).then(|| name.rsplit_once('/').map_or("", |(folder, _)| folder));
        rest
    })
}

impl Project for Checkout {
    type Error = Problem;

    fn now(&self) -> Timestamp {
        SystemTime::now().into()
    }

    fn status(&mut self) -> Result<Status, Problem> {
        (self.bytes, self.files) = (MOST_BYTES, MOST_FILES);
        let answer = self.ask_for_names(&[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--no-renames",
            // Otherwise, it would look into other repositories with their settings.
            "--ignore-submodules=all",
        ])?;
        let mut status = Status::default();
        let mut new = Vec::new();
        for line in names(&answer) {
            if let Some(commit) = line.strip_prefix("# branch.oid ") {
                status.commit = Some(commit).filter(|it| *it != "(initial)").map(Into::into);
                continue;
            }
            // How many words come before the name, and whether the third one is about a submodule.
            let name = match line.split_once(' ') {
                Some(("1", _)) => line.splitn(9, ' ').nth(8),
                Some(("u", _)) => line.splitn(11, ' ').nth(10),
                Some(("?", name)) => Some(name),
                _ => None,
            };
            let is_submodule = !line.starts_with('?')
                && line.split(' ').nth(2).is_some_and(|it| it.starts_with('S'));
            // With `/` at its end, it's another repository.
            let is_file = |name: &&str| !is_submodule && !name.ends_with('/');
            let Some(name) = name.filter(|name| is_file(name) && !is_compiled(name)) else {
                continue;
            };
            match line.starts_with('?') {
                true => new.push(name.into()),
                false => status.files.push(name.into()),
            }
        }
        status.files.extend(without_caches(new, &self.top));
        Ok(status)
    }

    fn in_commit(&mut self, commit: &Commit, names: &[Name]) -> Result<Vec<State>, Problem> {
        // A name that's two lines long would be two questions.
        let can_ask = |name: &&Name| !name.contains('\n');
        let asked: Vec<&Name> = names.iter().filter(can_ask).collect();
        let Some(commit) = commit.as_ref().filter(|_| !asked.is_empty()) else {
            return Ok(vec![None; names.len()]);
        };
        let questions = asked.iter().map(|name| format!("{commit}:{name}\n"));
        let questions: String = questions.collect();
        let mut states = Vec::with_capacity(asked.len());
        self.ask(
            &["cat-file", "--batch"],
            questions.as_bytes(),
            &mut |answer| {
                states = blobs(answer, asked.len())?;
                Ok(())
            },
        )?;
        let mut states = states.into_iter();
        let state = |name: &Name| can_ask(&name).then(|| states.next().flatten()).flatten();
        Ok(names.iter().map(state).collect())
    }
    fn between(&mut self, old: &Commit, new: &Commit) -> Result<Vec<Name>, Problem> {
        const DIFFERENT: [&str; 6] = [
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--no-commit-id",
        ];
        let answer = match (old, new) {
            (Some(old), Some(new)) => self.ask_for_names(&[&DIFFERENT[..], &[old, new]].concat()),
            (None, Some(only)) | (Some(only), None) => {
                self.ask_for_names(&["ls-tree", "-r", "-z", "--name-only", only])
            }
            (None, None) => return Ok(Vec::new()),
        };
        match answer {
            Ok(answer) => {
                let names = names(&answer).filter(|name| !is_compiled(name));
                Ok(names.map(Name::from).collect())
            }
            Err(Problem::Stopped) => Err(Problem::Stopped),
            // The old one may be gone for good.
            Err(Problem::Failed(problem)) => {
                tracing::debug!(problem, "nobody knows what's different in two commits");
                Ok(Vec::new())
            }
        }
    }

    fn on_disk(&mut self, files: &[(&Name, Option<&OnDisk>)]) -> Result<Vec<OnDisk>, Problem> {
        let mut found = Vec::with_capacity(files.len());
        for (name, known) in files {
            self.stop.check()?;
            found.push(self.read(name, *known));
        }
        Ok(found)
    }

    fn times(&mut self, name: &str, is_gone: bool) -> Times {
        let path = self.path(name);
        if is_gone {
            let folders = path.ancestors().skip(1);
            let folders = folders.take_while(|folder| folder.starts_with(&self.top));
            let about = folders
                .into_iter()
                .find_map(|folder| fs::metadata(folder).ok());
            return Times {
                changed: about.as_ref().and_then(written),
                born: None,
            };
        }
        let about = fs::symlink_metadata(&path).ok();
        Times {
            changed: system::changed(&path),
            born: about.and_then(|about| about.created().ok()).map(Into::into),
        }
    }

    fn written_since(&mut self, since: Timestamp) -> Result<Written, Problem> {
        let names = self.known_files()?;
        let mut in_folders: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for name in &names {
            let (folder, file) = name.rsplit_once('/').unwrap_or(("", name));
            in_folders.entry(folder).or_default().insert(file);
            for folder in folders_of(name) {
                in_folders.entry(folder).or_default();
            }
        }
        let mut found = Written::default();
        let is_later = |at: &Timestamp| *at >= since;
        for (folder, files) in in_folders {
            self.stop.check()?;
            let path = self.path(folder);
            let about = fs::metadata(&path).ok();
            let at = about.as_ref().and_then(written).filter(is_later);
            if let Some(at) = at.filter(|at| !has_just_come(&path, *at)) {
                found.folders.insert(folder.into(), at);
            }
            let in_folder = system::written_in(&path, &files);
            let in_folder = in_folder.into_iter().filter(|(_, at)| is_later(at));
            found.files.extend(in_folder.map(|(file, at)| {
                let name = match folder {
                    "" => file.into(),
                    folder => format!("{folder}/{file}").into(),
                };
                (name, at)
            }));
        }
        Ok(found)
    }
}

/// Reads the answer of `git cat-file --batch`: for each question, there's a line that ends with the kind and the size,
/// and then the content. If there's no such file, the line ends with `missing`.
fn blobs(answer: impl Read, count: usize) -> io::Result<Vec<State>> {
    let mut answer = BufReader::new(answer);
    let mut states = Vec::with_capacity(count);
    for _ in 0..count {
        let mut line = Vec::new();
        answer.read_until(b'\n', &mut line)?;
        let line = String::from_utf8_lossy(&line);
        let mut words = line.trim_end().rsplit(' ');
        let (Some(Ok(size)), Some(kind)) = (words.next().map(str::parse::<u64>), words.next())
        else {
            states.push(None);
            continue;
        };
        // The content ends with a line end of its own.
        let mut content = answer.by_ref().take(size + 1);
        let is_small = size <= LARGEST_TEXT as u64;
        let file = match is_small {
            true => {
                let mut bytes = Vec::new();
                content.read_to_end(&mut bytes)?;
                bytes.pop();
                File::in_git(&bytes)
            }
            false => {
                io::copy(&mut content, &mut io::sink())?;
                File {
                    stamp: Some((size, Timestamp::default())),
                    ..File::default()
                }
            }
        };
        states.push((kind == "blob").then_some(file));
    }
    Ok(states)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// On a busy computer, a program can need seconds to start, and the end of a host would have to wait for that.
    #[test]
    fn whoever_stops_a_git_doesnt_wait_until_it_has_started() {
        let (sender, status) = mpsc::channel();
        thread::spawn(move || {
            let stop = Stop::default();
            let started = stop.start(|| {
                stop.stop();
                // It waits for its input.
                let mut git = Command::new("git");
                git.args(["hash-object", "--stdin"]).stdin(Stdio::piped());
                Family::spawn(git, Priority::Low)
            });
            let _input = started.unwrap().unwrap();
            let git = stop.git().take();
            let _ = sender.send(git.unwrap().wait().unwrap());
        });
        let status = status.recv_timeout(Duration::from_secs(60));
        assert!(!status.expect("it goes on").success());
    }
}
