//! Reads files, and replaces them in one step. If somebody wants to change several at once, all of them change or
//! none.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Condvar, Mutex, PoisonError, TryLockError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

mod journal;
#[cfg_attr(windows, path = "files/windows.rs")]
#[cfg_attr(unix, path = "files/unix.rs")]
mod system;
use journal::{Decided, Move, Plan};
pub use journal::{Journal, finish};
use system::Draft;
#[cfg(windows)]
pub use system::create_folders;

/// How long to wait for a file that another program has locked. Virus scanners do that for a
/// moment after a file was written, and on a busy computer the moment can be long.
const PATIENCE: Duration = Duration::from_secs(5);

/// Files are changed in memory, several copies at once. That's for all files of one change together.
const LARGEST: u64 = 100 << 20;

/// The same for a [`target`](crate::paths::target). Fails if the path leads somewhere else by now.
pub fn open_target(path: &Path) -> io::Result<(File, Metadata)> {
    let (file, metadata) = open(path)?;
    system::check_place(&file, path)?;
    Ok((file, metadata))
}

/// Opens a file to read it. Folders, devices and the like are errors.
pub fn open(path: &Path) -> io::Result<(File, Metadata)> {
    // Opening a named pipe would wait for someone to write to it, so look first.
    let metadata = fs::metadata(path)?;
    if metadata.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    if !metadata.is_file() {
        return Err(io::Error::other("this isn't an ordinary file"));
    }
    Ok((patiently(|| File::open(path))?, metadata))
}

/// What it takes to change a file. It can be withdrawn until the last moment.
#[derive(Default)]
pub struct Permit {
    /// Locked while something is being changed.
    is_used: Mutex<bool>,
    is_withdrawn: AtomicBool,
}

impl Permit {
    /// Does something, and that says `true` as soon as a file has changed.
    fn spend<T>(&self, change: impl FnOnce(&mut bool) -> io::Result<T>) -> io::Result<T> {
        let mut is_used = self.is_used.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_withdrawn.load(Ordering::SeqCst) {
            return Err(io::Error::other("the call was interrupted"));
        }
        change(&mut is_used)
    }

    /// From now on nothing changes any more, except for what's changing right now.
    pub fn withdraw(&self) {
        self.is_withdrawn.store(true, Ordering::SeqCst);
    }

    /// Withdraws it, and returns `true` once it's certain that nothing has changed. If the change is
    /// happening right now, this waits for a while. Then the other side should have a result.
    pub async fn is_unused(&self) -> bool {
        self.withdraw();
        let begun = Instant::now();
        while begun.elapsed() < 2 * PATIENCE {
            let is_used = match self.is_used.try_lock() {
                Ok(is_used) => Some(*is_used),
                Err(TryLockError::Poisoned(is_used)) => Some(*is_used.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            };
            if is_used == Some(false) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        false
    }
}

/// Two sessions may work on the same file. Neither may undo what the other one has done, so they
/// take turns.
struct Turn<'a>(Vec<&'a Path>);

static BUSY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static NEXT: Condvar = Condvar::new();

impl<'a> Turn<'a> {
    /// For all of these at once. Each of them may be in there only once. Whoever waited for one of them with another
    /// one in hand could wait for ever.
    fn wait(paths: impl Iterator<Item = &'a Path>) -> Self {
        let paths: Vec<_> = paths.collect();
        let mut busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
        while paths.iter().any(|path| busy.contains(*path)) {
            busy = NEXT.wait(busy).unwrap_or_else(PoisonError::into_inner);
        }
        busy.extend(paths.iter().map(|path| path.to_path_buf()));
        Self(paths)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
        for path in &self.0 {
            busy.remove(*path);
        }
        NEXT.notify_all();
    }
}

/// A file that somebody wants to change.
#[derive(Debug)]
pub struct Target {
    /// Must be a [`target`](crate::paths::target). A link would be replaced by a file.
    pub path: PathBuf,
    /// What it's called when somebody talks about it.
    pub name: String,
}

/// Why nothing has changed. The files have the numbers that they have among all [targets](Target).
#[derive(Debug, Default)]
pub struct Trouble {
    /// For the model.
    pub text: String,
    /// Those that are the reason, if it's about any.
    pub failed: Vec<usize>,
    /// Those that have changed all the same, because it wasn't possible to put them back.
    pub changed: Vec<usize>,
}

/// What's in each of the files. Before a change, `None` means that there's no such file, and after it, that nothing
/// is different.
pub type Contents = Vec<Option<Vec<u8>>>;

/// Changes a file, or creates it. `make` gets the old content, if there is any, and returns the new
/// one, or `None` to leave the file alone. Errors start with `name`.
///
/// `path` must be a [`target`](crate::paths::target). A link would be replaced by a file.
pub fn change<T>(
    path: &Path,
    name: &str,
    permit: &Permit,
    make: impl Fn(Option<Vec<u8>>) -> Result<(Option<Vec<u8>>, T), Trouble>,
) -> Result<T, Trouble> {
    let target = Target {
        path: path.into(),
        name: name.into(),
    };
    change_all(&[target], permit, &Journal::default(), |mut old| {
        let (new, result) = make(old.pop().flatten())?;
        Ok((vec![new], result))
    })
}

/// The same for several files. Either all of them change or none, also if this process dies in between. No file may be
/// in there twice.
pub fn change_all<T>(
    targets: &[Target],
    permit: &Permit,
    journal: &Journal,
    make: impl Fn(Contents) -> Result<(Contents, T), Trouble>,
) -> Result<T, Trouble> {
    let trouble = |at: usize, problem: &str| Trouble {
        text: format!("{}: {problem}", targets[at].name),
        failed: vec![at],
        ..Trouble::default()
    };
    let _turn = Turn::wait(targets.iter().map(|target| &*target.path));
    let mut stale = 0;
    for _ in 0..3 {
        let (mut old, mut seen, mut size) = (Vec::new(), Vec::new(), 0);
        for (at, target) in targets.iter().enumerate() {
            let found = read_all(&target.path, &mut size);
            let found = found.map_err(|problem| trouble(at, &problem))?;
            let (content, metadata) = found.unzip();
            old.push(content);
            seen.push(metadata);
        }
        // They may have to be put back.
        let mut before = match targets.len() {
            1 => vec![None],
            _ => old.clone(),
        };
        let (new, result) = make(old)?;
        let mut steps = Vec::new();
        for (at, new) in new.iter().enumerate() {
            let Some(new) = new else { continue };
            let step = Step::new(at, &targets[at].path, new, permit);
            let mut step = step.map_err(|problem| trouble(at, &explain(problem)))?;
            (step.seen, step.old) = (seen[at].take(), before[at].take());
            steps.push(step);
        }
        match put_in_place(&mut steps, permit, journal) {
            Put::Done => return Ok(result),
            // Someone else, such as an editor, was faster. So start over.
            Put::Stale(at) => stale = at,
            Put::Failed(at, problem, left) => {
                let problem = explain(problem);
                let mut trouble = match at {
                    Some(at) => trouble(at, &problem),
                    None => Trouble {
                        text: problem,
                        ..Trouble::default()
                    },
                };
                if targets.len() > 1 && left.is_empty() {
                    trouble.text.push_str("\nSo none of the files has changed.");
                }
                for (at, problem) in left {
                    let (name, problem) = (&targets[at].name, explain(problem));
                    let more = format!(
                        "\n{name} still has its change, because it couldn't be put back: {problem}"
                    );
                    trouble.text.push_str(&more);
                    trouble.changed.push(at);
                }
                return Err(trouble);
            }
        }
    }
    Err(trouble(stale, "something else keeps changing it"))
}

/// The content of a file, if there is one. Adds to the size of all of them.
fn read_all(path: &Path, size: &mut u64) -> Result<Option<(Vec<u8>, Metadata)>, String> {
    let (mut file, metadata) = match open_target(path) {
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => return Ok(None),
        found => found.map_err(explain)?,
    };
    *size += metadata.len();
    if *size > LARGEST {
        let why = match *size == metadata.len() {
            true => "it's too large",
            false => "together with the ones before it, it's too large",
        };
        return Err(format!("{why}: {} MB", *size >> 20));
    }
    let mut content = Vec::with_capacity(metadata.len() as usize);
    file.read_to_end(&mut content).map_err(explain)?;
    Ok(Some((content, metadata)))
}

fn is_same(one: Option<&Metadata>, other: Option<&Metadata>) -> bool {
    let look = |metadata: &Metadata| (metadata.len(), metadata.modified().ok());
    one.map(look) == other.map(look)
}

/// A new content that's ready to be put in the place of a file, or where there was none. Everybody sees either the old
/// file or the new one, whatever happens to this process or to the computer. Permissions stay as they were.
struct Step<'a> {
    /// Which of the files it is.
    at: usize,
    path: &'a Path,
    draft: Draft,
    /// What the file looked like and what was in it, if there was one.
    seen: Option<Metadata>,
    old: Option<Vec<u8>>,
    /// What it looked like right after it was replaced.
    after: Option<Metadata>,
}

impl<'a> Step<'a> {
    fn new(at: usize, path: &'a Path, content: &[u8], permit: &Permit) -> io::Result<Self> {
        let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let there = match fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::other("this isn't an ordinary file"));
            }
            Ok(metadata) => {
                // A file that can't be written to can often still be replaced. That's not what anyone
                // wants who has protected it.
                patiently(|| system::check_writable(path, &metadata))?;
                Some(metadata)
            }
            Err(problem) if problem.kind() == io::ErrorKind::NotFound => {
                permit.spend(|_| system::create_folders(folder))?;
                None
            }
            Err(problem) => return Err(problem),
        };
        let mut draft = Draft::new(folder, name, there.is_some())?;
        draft.file().write_all(content)?;
        if let Some(there) = &there {
            draft.copy_permissions(path, there)?;
        }
        // Without this, the file could be empty after a power failure.
        draft.file().sync_data()?;
        Ok(Self {
            at,
            path,
            draft,
            seen: None,
            old: None,
            after: None,
        })
    }

    fn put(&mut self, mut guard: Option<File>) -> io::Result<()> {
        patiently(|| {
            #[cfg(test)]
            tests::before_replacing(self.path)?;
            self.draft.put_in_place(self.path, guard.take())
        })
    }

    /// The old content, ready to be put back.
    fn back(self) -> io::Result<Self> {
        // On Windows, nobody can write to the file as long as we have the new content open.
        drop(self.draft);
        let now = fs::metadata(self.path).ok();
        if !is_same(self.after.as_ref(), now.as_ref()) {
            return Err(io::Error::other("something else has changed it since"));
        }
        let old = self.old.as_ref().ok_or(io::ErrorKind::NotFound)?;
        let mut back = Self::new(self.at, self.path, old, &Permit::default())?;
        if let Some(time) = self.seen.as_ref().and_then(|it| it.modified().ok()) {
            back.draft.file().set_modified(time)?;
        }
        back.seen = now;
        Ok(back)
    }
}

/// What has become of the files.
enum Put {
    Done,
    /// This one isn't what it was when it was read, so nothing has happened.
    Stale(usize),
    /// This one couldn't be replaced, or it wasn't about any of them. So the ones before it have their old content
    /// again, except for these.
    Failed(Option<usize>, io::Error, Vec<(usize, io::Error)>),
}

fn put_in_place(steps: &mut Vec<Step>, permit: &Permit, journal: &Journal) -> Put {
    let mut at = None;
    let put = patiently(|| {
        at = None;
        permit.spend(|is_used| {
            // Every time, because others can change them while we wait.
            let mut guards = Vec::with_capacity(steps.len());
            for step in &*steps {
                at = Some(step.at);
                guards.push(system::keep_writers_out(step.path)?);
            }
            let is_stale = |step: &&Step| {
                let now = fs::metadata(step.path).ok();
                !is_same(step.seen.as_ref(), now.as_ref())
            };
            if let Some(step) = steps.iter().find(is_stale) {
                return Ok(Put::Stale(step.at));
            }
            if let [step] = &mut **steps {
                let guard = guards.pop().flatten();
                step.draft.put_in_place(step.path, guard)?;
                *is_used = true;
                return Ok(Put::Done);
            }
            at = None;
            let put = put_all_in_place(steps, guards, journal)?;
            *is_used = match &put {
                Put::Failed(_, _, left) => !left.is_empty(),
                _ => true,
            };
            Ok(put)
        })
    });
    put.unwrap_or_else(|problem| Put::Failed(at, problem, Vec::new()))
}

/// An error means that nothing has happened, and all steps are still there.
fn put_all_in_place(
    steps: &mut Vec<Step>,
    guards: Vec<Option<File>>,
    journal: &Journal,
) -> io::Result<Put> {
    let moves = steps
        .iter()
        .map(|it| Move::new(it.draft.path(), it.path, it.seen.as_ref()));
    let plan = Plan {
        moves: moves.collect(),
        unneeded: Vec::new(),
    };
    let stay = || steps.iter_mut().try_for_each(|step| step.draft.stay());
    let decided = journal.decide(&plan, stay)?;
    let mut steps = std::mem::take(steps);
    for (index, guard) in guards.into_iter().enumerate() {
        let step = &mut steps[index];
        if let Err(problem) = step.put(guard) {
            let at = Some(step.at);
            let rest = steps.split_off(index);
            let left = put_back(steps, &rest, decided.as_ref());
            // As long as these are there, the plan has to know of them.
            drop(rest);
            decided.into_iter().for_each(Decided::end);
            return Ok(Put::Failed(at, problem, left));
        }
        step.after = fs::metadata(step.path).ok();
    }
    system::settle(steps.iter().map(|step| &step.draft));
    decided.into_iter().for_each(Decided::end);
    Ok(Put::Done)
}

/// Gives the files that are `done` their old content back, and says for which ones that wasn't possible. The drafts
/// of the `rest` aren't needed any more.
fn put_back(done: Vec<Step>, rest: &[Step], decided: Option<&Decided>) -> Vec<(usize, io::Error)> {
    let (mut back, mut left) = (Vec::new(), Vec::new());
    for step in done {
        let at = step.at;
        match step.back() {
            Ok(step) => back.push(step),
            Err(problem) => left.push((at, problem)),
        }
    }
    let moves = back
        .iter()
        .map(|it| Move::new(it.draft.path(), it.path, it.seen.as_ref()));
    let plan = Plan {
        moves: moves.collect(),
        unneeded: rest.iter().map(|it| it.draft.path().into()).collect(),
    };
    if let Some(decided) = decided {
        // If this fails, it's only a problem for whoever kills this process right now.
        let _ = decided.replace(&plan, || {
            back.iter_mut().try_for_each(|step| step.draft.stay())
        });
    }
    for step in &mut back {
        if let Err(problem) = step.put(None) {
            left.push((step.at, problem));
        }
    }
    system::settle(back.iter().map(|step| &step.draft));
    left
}

/// What a model should know about an error. The system's own words are often about something else.
pub fn explain(problem: io::Error) -> String {
    match problem.kind() {
        io::ErrorKind::NotFound => "it doesn't exist".into(),
        io::ErrorKind::IsADirectory => "it's a folder".into(),
        io::ErrorKind::PermissionDenied if problem.raw_os_error().is_some() => {
            format!("access is denied ({problem})")
        }
        _ => problem.to_string(),
    }
}

/// Tries again while the error looks like one that goes away by itself.
fn patiently<T>(mut action: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let begun = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        match action() {
            Err(problem) if system::may_pass(&problem) && begun.elapsed() < PATIENCE => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// A name for something that's only there for a moment.
fn temporary_name(name: &OsStr) -> std::ffi::OsString {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let mut temporary = std::ffi::OsString::from(".");
    // Some file systems don't take names of more than 255 bytes.
    let name = name.to_string_lossy();
    temporary.push(&name[..name.floor_char_boundary(150)]);
    temporary.push(format!(".sepulkit-{}-{number}", std::process::id()));
    temporary
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    type Hook = Box<dyn Fn(&Path) -> io::Result<()>>;

    thread_local! {
        /// Tests can decide here what happens right before one of several files is replaced.
        static BEFORE: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub fn before_replacing(path: &Path) -> io::Result<()> {
        BEFORE.with_borrow(|before| before.as_ref().map_or(Ok(()), |before| before(path)))
    }

    /// Whatever is there.
    fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
        let mut step = Step::new(0, path, content, &Permit::default())?;
        step.seen = fs::metadata(path).ok();
        match put_in_place(&mut vec![step], &Permit::default(), &Journal::default()) {
            Put::Done => Ok(()),
            Put::Stale(_) => panic!("nobody else is there"),
            Put::Failed(_, problem, _) => Err(problem),
        }
    }

    /// A [`Target`] always has a real path. On GitHub's Windows, `TEMP` is a short name for something else.
    pub fn tempdir() -> tempfile::TempDir {
        let all = crate::paths::real(&std::env::temp_dir()).unwrap();
        tempfile::tempdir_in(all).unwrap()
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Programs of strangers can do that while a tool of ours is at work, and then it could be any file of the user.
    #[cfg(windows)]
    #[test]
    fn nobody_can_put_another_folder_in_the_place_of_one() {
        let folder = tempdir();
        let root = folder.path();
        let prepare = || {
            for name in [r"project\sub", r"project\old", "theirs"] {
                let _ = fs::remove_dir(root.join(name));
                let _ = fs::remove_dir_all(root.join(name));
            }
            fs::create_dir_all(root.join(r"project\sub")).unwrap();
            fs::create_dir(root.join("theirs")).unwrap();
            fs::write(root.join(r"project\sub\a"), "old").unwrap();
            fs::write(root.join(r"theirs\a"), "secret").unwrap();
        };
        let swap = || {
            fs::rename(root.join(r"project\sub"), root.join(r"project\old")).unwrap();
            crate::testing::link_folder(&root.join("theirs"), &root.join(r"project\sub"));
        };
        for (path, is_early) in [
            (r"project\sub\a", true),
            (r"project\sub\a", false),
            (r"project\sub\new", false),
            (r"project\sub\more\new", false),
        ] {
            prepare();
            let target = crate::paths::target(&root.join(path)).unwrap();
            if is_early {
                swap();
            }
            let result = change(&target, "it", &Permit::default(), |old| {
                assert_ne!(old.as_deref(), Some(&b"secret"[..]));
                swap();
                Ok((Some(b"new".to_vec()), ()))
            });
            let text = result.unwrap_err().text;
            assert!(text.contains("somewhere else"), "{path}: {text}");
            assert_eq!(names(&root.join("theirs")), ["a"], "{path}");
            assert_eq!(fs::read(root.join(r"theirs\a")).unwrap(), b"secret");
            assert!(open_target(&root.join(r"project\sub\a")).is_err());
        }

        // From the moment when it's certain where the new content goes, nobody can do that any more.
        prepare();
        let sub = root.join(r"project\sub");
        let draft = Draft::new(&sub, OsStr::new("a"), false).unwrap();
        for folder in [&sub, &root.join("project")] {
            assert!(fs::rename(folder, root.join("other")).is_err());
            let mut ren = std::process::Command::new("cmd");
            let ren = ren.args(["/d", "/c", "ren"]).arg(folder).arg("other");
            assert!(!ren.output().unwrap().status.success());
        }
        drop(draft);
        let held = crate::paths::held::hold(&sub).unwrap();
        assert!(fs::rename(&sub, root.join("other")).is_err());
        assert!(fs::rename(root.join("project"), root.join("other")).is_err());
        drop(held);
        fs::rename(&sub, root.join("other")).unwrap();
    }

    #[test]
    fn files_are_created_and_replaced() {
        let folder = tempdir();
        let path = folder.path().join("new").join("grüße 日本.txt");
        replace(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        replace(&path, b"").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"");
        assert_eq!(names(path.parent().unwrap()), ["grüße 日本.txt"]);

        assert!(replace(folder.path(), b"").is_err());
        let problem = replace(&path.join("below a file"), b"").unwrap_err();
        assert_ne!(problem.kind(), io::ErrorKind::Interrupted, "{problem}");
        assert_eq!(names(path.parent().unwrap()), ["grüße 日本.txt"]);
    }

    const CONTENTS: [(u8, usize); 2] = [(b'a', 3_000_000), (b'b', 2_000_000)];

    #[test]
    #[ignore = "only does something when another test starts it"]
    fn replace_forever() {
        let Some(path) = std::env::var_os("SEPULKIT_REPLACE") else {
            return;
        };
        let contents = CONTENTS.map(|(byte, length)| vec![byte; length]);
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(60) {
            for content in &contents {
                replace(Path::new(&path), content).unwrap();
            }
        }
    }

    #[test]
    fn a_killed_process_leaves_no_half_file() {
        let folder = tempdir();
        let path = folder.path().join("a");
        let is_complete = |content: &[u8]| {
            let first = content.first().copied().unwrap_or_default();
            CONTENTS.contains(&(first, content.len())) && content.iter().all(|byte| *byte == first)
        };
        let mut left_behind = 0;
        for round in 0..30 {
            let mut writer = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["files::tests::replace_forever", "--exact", "--ignored"])
                .env("SEPULKIT_REPLACE", &path)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            while !path.exists() {
                thread::sleep(Duration::from_millis(1));
            }
            // At a different moment every time.
            thread::sleep(Duration::from_millis(100 + round * 7));
            writer.kill().unwrap();
            writer.wait().unwrap();
            assert!(is_complete(&fs::read(&path).unwrap()), "round {round}");
            fs::remove_file(&path).unwrap();
            // Drafts only stay if the process died between their first two steps, when they're empty,
            // or between their last two, when they're complete. macOS can't do that.
            for name in names(folder.path()) {
                let draft = fs::read(folder.path().join(&name)).unwrap();
                let is_whole = draft.is_empty() || is_complete(&draft);
                assert!(cfg!(target_os = "macos") || is_whole, "{name}");
                fs::remove_file(folder.path().join(&name)).unwrap();
                left_behind += 1;
            }
        }
        println!("drafts left behind: {left_behind} of 30");
    }

    const NAMES: [&str; 3] = ["a", "b", "c"];

    fn all(folder: &Path) -> Vec<Target> {
        let targets = NAMES.map(|name| Target {
            path: folder.join(name),
            name: name.into(),
        });
        targets.into()
    }

    fn numbers(folder: &Path) -> [u32; 3] {
        let number = |name| fs::read_to_string(folder.join(name)).unwrap();
        NAMES.map(|name| number(name).trim().parse().unwrap())
    }

    /// Adds one to the number in each of them.
    fn count(folder: &Path, journal: &Journal) -> Result<(), Trouble> {
        change_all(&all(folder), &Permit::default(), journal, |old| {
            let more = old.into_iter().map(|old| {
                let old = String::from_utf8(old.unwrap()).unwrap();
                let number: u32 = old.trim().parse().unwrap();
                Some(format!("{:>9}", number + 1).into_bytes())
            });
            Ok((more.collect(), ()))
        })
    }

    fn with_numbers() -> tempfile::TempDir {
        let folder = tempdir();
        for name in NAMES {
            fs::write(folder.path().join(name), "0").unwrap();
        }
        folder
    }

    #[test]
    fn several_files_change_or_none() {
        let folder = with_numbers();
        let folder = folder.path();
        let journal = Journal::default();
        journal.open(folder.join("plans"));
        count(folder, &journal).unwrap();
        assert_eq!(numbers(folder), [1; 3]);

        // The last one can't be replaced.
        let looks =
            || NAMES.map(|name| fs::metadata(folder.join(name)).unwrap().modified().unwrap());
        let before = looks();
        let fail = |path: &Path| match path.ends_with("c") {
            true => Err(io::Error::other("no")),
            false => Ok(()),
        };
        BEFORE.set(Some(Box::new(fail)));
        let trouble = count(folder, &journal).unwrap_err();
        assert_eq!(trouble.text, "c: no\nSo none of the files has changed.");
        assert_eq!(trouble.failed, [2]);
        assert!(trouble.changed.is_empty());
        assert_eq!((numbers(folder), looks()), ([1; 3], before));

        // Meanwhile, somebody else changes the first one. That has to stay.
        let (first, new) = (folder.join("a"), folder.join("new"));
        BEFORE.set(Some(Box::new(move |path| {
            if path.ends_with("b") {
                fs::write(&new, "from someone else")?;
                fs::rename(&new, &first)?;
            }
            fail(path)
        })));
        let trouble = count(folder, &journal).unwrap_err();
        assert_eq!((trouble.failed, trouble.changed), (vec![2], vec![0]));
        assert!(
            trouble.text.contains("a still has its change"),
            "{}",
            trouble.text
        );
        let first = fs::read_to_string(folder.join("a")).unwrap();
        assert_eq!(first, "from someone else");
        assert_eq!(fs::read_to_string(folder.join("b")).unwrap().trim(), "1");
        BEFORE.set(None);
        assert_eq!(names(folder), ["a", "b", "c", "plans"]);
        assert!(names(&folder.join("plans")).is_empty());
    }

    #[test]
    #[ignore = "only does something when another test starts it"]
    fn count_forever() {
        let Some(folder) = std::env::var_os("SEPULKIT_COUNT").map(PathBuf::from) else {
            return;
        };
        let fails = std::env::var_os("SEPULKIT_COUNT_FAILS").is_some();
        let journal = Journal::default();
        journal.open(folder.join("plans"));
        // Then it's likely that somebody ends it just here.
        BEFORE.set(Some(Box::new(move |path| {
            thread::sleep(Duration::from_millis(30));
            match fails && path.ends_with("c") {
                true => Err(io::Error::other("no")),
                false => Ok(()),
            }
        })));
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(60) {
            let done = count(&folder, &journal);
            assert_eq!(done.is_err(), fails);
        }
    }

    /// Whatever it was doing at that moment, the next one can tell.
    #[test]
    fn a_killed_process_leaves_no_half_change() {
        for fails in [false, true] {
            let folder = with_numbers();
            let folder = folder.path();
            let plans = folder.join("plans");
            let mut halves = 0;
            for round in 0..15 {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args(["files::tests::count_forever", "--exact", "--ignored"])
                    .env("SEPULKIT_COUNT", folder)
                    .stdout(std::process::Stdio::null());
                if fails {
                    child.env("SEPULKIT_COUNT_FAILS", "1");
                }
                let mut child = child.spawn().unwrap();
                let mut wait_until = |is_so: &dyn Fn() -> bool| {
                    while !is_so() {
                        assert!(
                            child.try_wait().unwrap().is_none(),
                            "it has ended by itself"
                        );
                        thread::sleep(Duration::from_millis(1));
                    }
                };
                wait_until(&|| fs::read_dir(&plans).is_ok_and(|mut all| all.next().is_some()));
                thread::sleep(Duration::from_millis(20 + round * 17));
                // Any moment will do for half of them, and the others are in the middle of it.
                if round % 2 == 1 {
                    let read = |name| fs::read(folder.join(name)).ok();
                    wait_until(&|| read("a") != read("c"));
                }
                child.kill().unwrap();
                child.wait().unwrap();
                let left = numbers(folder);
                halves += usize::from(left[0] != left[2] || left[1] != left[2]);
                let notes = finish(&plans);
                let now = numbers(folder);
                assert_eq!(now, [now[0]; 3], "round {round}: {left:?}, {notes:?}");
                assert!(names(&plans).is_empty());
                // Where a draft has a name from the beginning, one from before the plan can stay behind. On Windows,
                // that's only so while it's still empty.
                let mut left = names(folder);
                left.retain(|name| {
                    let draft = folder.join(name);
                    let is_empty =
                        name.starts_with('.') && fs::metadata(&draft).unwrap().len() == 0;
                    let may_stay = cfg!(windows) && is_empty;
                    if may_stay {
                        fs::remove_file(draft).unwrap();
                    }
                    !may_stay
                });
                if cfg!(not(target_os = "macos")) {
                    assert_eq!(left, ["a", "b", "c", "plans"]);
                }
            }
            assert!(halves > 0, "nobody was killed in between");
            println!("{halves} of 15 were killed in between");
        }
    }

    #[test]
    fn nobody_elses_change_is_lost() {
        let folder = tempdir();
        let path = folder.path().join("a");
        fs::write(&path, "0").unwrap();
        // While the new content is being made, an editor saves the file.
        let rounds = std::cell::Cell::new(0);
        let make = |old: Option<Vec<u8>>| {
            let old = String::from_utf8(old.unwrap()).unwrap();
            if rounds.replace(1) == 0 {
                fs::write(&path, "changed by someone else").unwrap();
            }
            Ok((Some(format!("{old}, and by us").into_bytes()), ()))
        };
        change(&path, "a", &Permit::default(), make).unwrap();
        let expected = "changed by someone else, and by us";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);

        // Many at once are no problem.
        fs::write(&path, "0").unwrap();
        thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| {
                    let count = |old: Option<Vec<u8>>| {
                        let old: u32 = String::from_utf8(old.unwrap()).unwrap().parse().unwrap();
                        Ok((Some((old + 1).to_string().into_bytes()), ()))
                    };
                    change(&path, "a", &Permit::default(), count).unwrap();
                });
            }
        });
        assert_eq!(fs::read_to_string(&path).unwrap(), "10");
    }

    #[tokio::test]
    async fn without_a_permit_nothing_changes() {
        let folder = tempdir();
        let path = folder.path().join("a");
        fs::write(&path, "old").unwrap();
        let permit = Permit::default();
        // The call is cancelled while the new content is being made.
        let make = |_: Option<Vec<u8>>| {
            let withdrawn = std::pin::pin!(permit.is_unused());
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(withdrawn.poll(&mut context).is_ready());
            Ok((Some(b"new".to_vec()), ()))
        };
        assert!(change(&path, "a", &permit, make).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        let new = folder.path().join("new").join("b");
        let make = |_: Option<Vec<u8>>| Ok((Some(b"new".to_vec()), ()));
        assert!(change(&new, "b", &permit, make).is_err());
        assert_eq!(names(folder.path()), ["a"], "no new folder either");

        // Afterwards it's too late, and nobody may say that nothing has changed.
        let permit = Permit::default();
        change(&path, "a", &permit, |_| Ok((Some(b"new".to_vec()), ()))).unwrap();
        assert!(!permit.is_unused().await);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    /// A call can also just disappear, together with the task that it's in.
    #[tokio::test]
    async fn a_dropped_call_changes_nothing() {
        let folder = tempdir();
        let path = folder.path().join("a");
        let (started, mut begin) = tokio::sync::mpsc::unbounded_channel();
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        let (end, mut ended) = tokio::sync::mpsc::unbounded_channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let target = path.clone();
        let call = crate::blocking(&cancel, move |permit| {
            let result = change(&target, "a", permit, |_| {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Ok((Some(b"1".to_vec()), ()))
            });
            end.send(result.is_ok()).unwrap();
            result.map_err(|trouble| trouble.text)
        });
        tokio::select! {
            _ = call => panic!("it can't be done yet"),
            _ = begin.recv() => {}
        }
        finish.send(()).unwrap();
        assert_eq!(ended.recv().await, Some(false));
        assert!(!path.exists());
    }

    #[test]
    fn a_slow_file_doesnt_hold_up_the_others() {
        let folder = tempdir();
        let (slow, fast) = (folder.path().join("slow"), folder.path().join("fast"));
        let (started, begin) = std::sync::mpsc::channel();
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        thread::scope(|scope| {
            scope.spawn(|| {
                let (started, wait) = (started, wait);
                change(&slow, "slow", &Permit::default(), |_| {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok((Some(b"1".to_vec()), ()))
                })
                .unwrap();
            });
            begin.recv().unwrap();
            change(&fast, "fast", &Permit::default(), |_| {
                Ok((Some(b"2".to_vec()), ()))
            })
            .unwrap();
            finish.send(()).unwrap();
        });
        assert_eq!(names(folder.path()), ["fast", "slow"]);
    }

    #[test]
    fn long_paths_and_names_work() {
        let folder = tempdir();
        let mut path = folder.path().to_owned();
        for _ in 0..6 {
            path.push("a".repeat(60));
        }
        path.push("n".repeat(200));
        assert!(path.as_os_str().len() > 500);
        replace(&path, b"one").unwrap();
        replace(&path, b"two").unwrap();
        let (mut file, _) = open(&path).unwrap();
        assert_eq!(io::read_to_string(&mut file).unwrap(), "two");
    }

    #[test]
    fn a_protected_file_stays() {
        let folder = tempdir();
        let path = folder.path().join("a");
        fs::write(&path, "old").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions.clone()).unwrap();

        let begun = Instant::now();
        let problem = replace(&path, b"new").unwrap_err();
        assert_eq!(problem.kind(), io::ErrorKind::PermissionDenied);
        assert!(begun.elapsed() < PATIENCE);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(folder.path()), ["a"]);

        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "it's deleted right away"
        )]
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
    }

    #[test]
    fn a_reader_never_sees_half_a_file() {
        let folder = tempdir();
        let path = folder.path().join("a");
        let contents = [vec![b'a'; 300_000], vec![b'b'; 200_000]];
        replace(&path, &contents[0]).unwrap();
        thread::scope(|scope| {
            let writer = scope.spawn(|| {
                for round in 0..60 {
                    replace(&path, &contents[round % 2]).unwrap();
                }
            });
            while !writer.is_finished() {
                let (mut file, _) = open(&path).unwrap();
                let mut seen = Vec::new();
                file.read_to_end(&mut seen).unwrap();
                assert!(contents.contains(&seen), "{} bytes", seen.len());
            }
        });
        assert_eq!(names(folder.path()), ["a"]);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_stay() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let folder = tempdir();
        let path = folder.path().join("a");
        replace(&path, b"new").unwrap();
        let fresh = folder.path().join("fresh");
        fs::write(&fresh, "").unwrap();
        let mode = |path| fs::metadata(path).unwrap().mode();
        assert_eq!(mode(&path), mode(&fresh), "like any new file");

        for wanted in [0o755, 0o600, 0o640] {
            fs::set_permissions(&path, fs::Permissions::from_mode(wanted)).unwrap();
            replace(&path, b"newer").unwrap();
            assert_eq!(mode(&path) & 0o7777, wanted);
        }

        // Access lists are kept the same way, but not every system has the tools to set one.
        let file = File::open(&path).unwrap();
        let name = if cfg!(target_os = "macos") {
            "sepulkit.note"
        } else {
            "user.note"
        };
        let flags = rustix::fs::XattrFlags::empty();
        if rustix::fs::fsetxattr(&file, name, b"kept", flags).is_ok() {
            replace(&path, b"newest").unwrap();
            let mut value = [0; 10];
            let length = rustix::fs::getxattr(&path, name, &mut value).unwrap();
            assert_eq!(&value[..length], b"kept");
        }
    }

    #[cfg(windows)]
    #[test]
    fn permissions_stay() {
        let folder = tempdir();
        let path = folder.path().join("a");
        fs::write(&path, "old").unwrap();
        let run = |program: &str, arguments: &[&str]| {
            let output = std::process::Command::new(program)
                .args(arguments)
                .arg(&path)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        // No longer what the folder says, but one entry of its own.
        let user = std::env::var("USERNAME").unwrap();
        let grant = format!("{user}:(F)");
        let changed = std::process::Command::new("icacls")
            .arg(&path)
            .args(["/inheritance:r", "/grant:r", &grant])
            .output()
            .unwrap();
        assert!(changed.status.success(), "{changed:?}");
        run("attrib", &["+h"]);
        let before = (run("icacls", &[]), run("attrib", &[]));
        replace(&path, b"new").unwrap();
        assert_eq!((run("icacls", &[]), run("attrib", &[])), before);
        assert!(
            !before.0.contains("(I)"),
            "nothing is inherited: {}",
            before.0
        );
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;

        let folder = tempdir();
        let path = folder.path().join("a");
        fs::write(&path, "old").unwrap();
        // Nobody else may do anything with it in the meantime.
        let lock = || {
            File::options()
                .read(true)
                .share_mode(0)
                .open(&path)
                .unwrap()
        };
        for action in [
            &(|| drop(open(&path).unwrap())) as &dyn Fn(),
            &(|| replace(&path, b"new").unwrap()),
        ] {
            let locked = lock();
            thread::scope(|scope| {
                scope.spawn(|| {
                    thread::sleep(Duration::from_millis(300));
                    drop(locked);
                });
                let begun = Instant::now();
                action();
                assert!(begun.elapsed() > Duration::from_millis(200));
            });
        }
        assert_eq!(fs::read(&path).unwrap(), b"new");

        // If it takes too long, nothing has happened.
        let locked = lock();
        assert!(replace(&path, b"newer").is_err());
        drop(locked);
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(names(folder.path()), ["a"]);

        // Many programs let others write to a file that they have open, but not replace it. Only
        // the last step fails then.
        let in_use = || {
            File::options()
                .read(true)
                .write(true)
                .share_mode(3)
                .open(&path)
        };
        let used = in_use().unwrap();
        assert!(replace(&path, b"newer").is_err());
        drop(used);
        assert_eq!(names(folder.path()), ["a"], "no draft stays behind");

        // And what they write in the meantime stays.
        let mut used = in_use().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                used.write_all(b"from someone else").unwrap();
                drop(used);
            });
            let seen = fs::metadata(&path).ok();
            let mut step = Step::new(0, &path, b"newer", &Permit::default()).unwrap();
            step.seen = seen;
            let put = put_in_place(&mut vec![step], &Permit::default(), &Journal::default());
            assert!(matches!(put, Put::Stale(0)));
        });
        assert_eq!(fs::read(&path).unwrap(), b"from someone else");
        assert_eq!(names(folder.path()), ["a"]);
    }

    /// Set `SEPULKIT_FOLDER` to a folder on another file system, such as a network share or a USB
    /// stick.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a folder on another file system"]
    fn other_file_systems_work() {
        let folder = tempfile::tempdir_in(std::env::var_os("SEPULKIT_FOLDER").unwrap()).unwrap();
        let path = folder.path().join("a");
        for content in [b"one", b"two"] {
            replace(&path, content).unwrap();
            assert_eq!(fs::read(&path).unwrap(), content);
            assert_eq!(names(folder.path()), ["a"]);
        }
    }
}
