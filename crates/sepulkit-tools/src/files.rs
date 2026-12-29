//! Reads files, and replaces them in one step.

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

#[cfg_attr(windows, path = "files/windows.rs")]
#[cfg_attr(unix, path = "files/unix.rs")]
mod system;
use system::Draft;

/// How long to wait for a file that another program has locked. Virus scanners do that for a
/// moment after a file was written, and on a busy computer the moment can be long.
const PATIENCE: Duration = Duration::from_secs(5);

/// Files are changed in memory, several copies at once.
const LARGEST: u64 = 100 << 20;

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
    /// Does something that returns whether it has changed the file.
    fn spend(&self, change: impl FnOnce() -> io::Result<bool>) -> io::Result<bool> {
        let mut is_used = self.is_used.lock().unwrap_or_else(PoisonError::into_inner);
        if self.is_withdrawn.load(Ordering::SeqCst) {
            return Err(io::Error::other("the call was interrupted"));
        }
        let has_changed = change()?;
        *is_used |= has_changed;
        Ok(has_changed)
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
struct Turn<'a>(&'a Path);

static BUSY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static NEXT: Condvar = Condvar::new();

impl<'a> Turn<'a> {
    fn wait(path: &'a Path) -> Self {
        let mut busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
        while !busy.insert(path.into()) {
            busy = NEXT.wait(busy).unwrap_or_else(PoisonError::into_inner);
        }
        Self(path)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut busy = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
        busy.remove(self.0);
        NEXT.notify_all();
    }
}

/// Changes a file, or creates it. `make` gets the old content, if there is any, and returns the new
/// one, or `None` to leave the file alone. Errors start with `name`.
///
/// `path` must be a [`target`](crate::paths::target). A link would be replaced by a file.
pub fn change<T>(
    path: &Path,
    name: &str,
    permit: &Permit,
    make: impl Fn(Option<Vec<u8>>) -> Result<(Option<Vec<u8>>, T), String>,
) -> Result<T, String> {
    let explain = |problem| format!("{name}: {}", explain(problem));
    let _turn = Turn::wait(path);
    for _ in 0..3 {
        let old = match open(path) {
            Ok((_, metadata)) if metadata.len() > LARGEST => {
                return Err(format!(
                    "{name}: it's too large: {} MB",
                    metadata.len() >> 20
                ));
            }
            Ok((mut file, metadata)) => {
                let mut content = Vec::with_capacity(metadata.len() as usize);
                file.read_to_end(&mut content).map_err(explain)?;
                Some((content, metadata))
            }
            Err(problem) if problem.kind() == io::ErrorKind::NotFound => None,
            Err(problem) => return Err(explain(problem)),
        };
        let (content, seen) = old.unzip();
        let (new, result) = make(content)?;
        let Some(new) = new else {
            return Ok(result);
        };
        // Someone else, such as an editor, may have been faster. Then start over.
        let is_expected = |now: Option<&Metadata>| is_same(seen.as_ref(), now);
        if replace(path, &new, permit, is_expected).map_err(explain)? {
            return Ok(result);
        }
    }
    Err(format!("{name}: something else keeps changing it"))
}

fn is_same(one: Option<&Metadata>, other: Option<&Metadata>) -> bool {
    let look = |metadata: &Metadata| (metadata.len(), metadata.modified().ok());
    one.map(look) == other.map(look)
}

/// Puts `content` in the place of a file, or creates it. Everybody sees either the old file or the
/// new one, whatever happens to this process or to the computer. Permissions stay as they were.
///
/// At the last moment, `is_expected` gets what's there now, if anything. If it returns `false`, so
/// does this, and nothing has happened.
fn replace(
    path: &Path,
    content: &[u8],
    permit: &Permit,
    is_expected: impl Fn(Option<&Metadata>) -> bool,
) -> io::Result<bool> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let old = match fs::metadata(path) {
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
            permit.spend(|| fs::create_dir_all(folder).map(|()| false))?;
            None
        }
        Err(problem) => return Err(problem),
    };

    let mut draft = Draft::new(folder, name, old.is_some())?;
    draft.file().write_all(content)?;
    if let Some(old) = &old {
        draft.copy_permissions(path, old)?;
    }
    // Without this, the file could be empty after a power failure.
    draft.file().sync_data()?;
    patiently(|| {
        permit.spend(|| {
            // Every time, because others can change it while we wait.
            let guard = system::keep_writers_out(path)?;
            let is_expected = is_expected(fs::metadata(path).ok().as_ref());
            if is_expected {
                draft.put_in_place(path, guard)?;
            }
            Ok(is_expected)
        })
    })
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
    use super::*;

    fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
        super::replace(path, content, &Permit::default(), |_| true).map(|done| assert!(done))
    }

    fn names(folder: &Path) -> Vec<String> {
        let entries = fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn files_are_created_and_replaced() {
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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

    #[test]
    fn nobody_elses_change_is_lost() {
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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
            result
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
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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

        let folder = tempfile::tempdir().unwrap();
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
        let folder = tempfile::tempdir().unwrap();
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

        let folder = tempfile::tempdir().unwrap();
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
            let seen = fs::metadata(&path).unwrap();
            let done = super::replace(&path, b"newer", &Permit::default(), |now| {
                is_same(Some(&seen), now)
            });
            assert!(!done.unwrap());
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
