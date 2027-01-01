//! A place where nothing belongs to anybody, with the real git.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use sepulkit_saved::{About, Drives, Entry, How, Kept, Loss, Pending, Store, find};
use tempfile::TempDir;

/// A folder with a repository, a second checkout of it and Sepulkit's own folder.
pub struct World {
    root: TempDir,
}

pub type Files = BTreeMap<PathBuf, Vec<u8>>;

impl World {
    pub fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }

    pub fn at(root: TempDir) -> Self {
        let config = "[core]\nautocrlf = false\nlongpaths = true\n[init]\ndefaultBranch = main\n\
                      [protocol \"file\"]\nallow = always\n[gc]\nauto = 0\n[advice]\ndetachedHead = false\n";
        fs::write(root.path().join("gitconfig"), config).unwrap();
        fs::create_dir(root.path().join("own")).unwrap();
        Self { root }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        let root = fs::canonicalize(self.root.path()).unwrap();
        // Git doesn't know the long form that Windows has for this.
        let root = root.to_str().unwrap().trim_start_matches(r"\\?\");
        let parts = name.split('/').filter(|part| !part.is_empty());
        parts.fold(root.into(), |path: PathBuf, part| path.join(part))
    }

    pub fn write(&self, name: &str, content: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn command(&self) -> Command {
        let mut git = Command::new("git");
        let home = self.root.path();
        git.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home)
            .env("LC_ALL", "C");
        for who in ["AUTHOR", "COMMITTER"] {
            git.env(format!("GIT_{who}_NAME"), "a");
            git.env(format!("GIT_{who}_EMAIL"), "a@a.example");
        }
        git
    }

    pub fn try_git(&self, folder: &str, arguments: &[&str]) -> bool {
        let mut git = self.command();
        let done = git.current_dir(self.path(folder)).args(arguments).output();
        done.unwrap().status.success()
    }

    #[track_caller]
    pub fn git(&self, folder: &str, arguments: &[&str]) -> Vec<u8> {
        let mut git = self.command();
        let done = git.current_dir(self.path(folder)).args(arguments).output();
        let done = done.unwrap();
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {arguments:?}: {problem}");
        done.stdout
    }

    /// `drives/x` is another drive, and nobody has built `drives/stick` in.
    pub fn store(&self) -> Store {
        Store::with_drives(self.path("own/saved"), Arc::new(Made(self.path("drives"))))
    }

    pub fn keep(&self, losses: &[Loss]) -> Pending {
        let git = || self.command();
        let until = Instant::now() + Duration::from_secs(60);
        self.store().keep(about(1), find(losses, &git, until))
    }
    /// Everything in some folders, without what's in a `.git`.
    pub fn files(&self, folders: &[&str]) -> Files {
        let mut files = Files::new();
        let mut open: Vec<PathBuf> = folders.iter().map(|name| self.path(name)).collect();
        while let Some(folder) = open.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let entry = entry.unwrap();
                if entry.file_name() == ".git" {
                    continue;
                }
                match entry.file_type().unwrap().is_dir() {
                    true => open.push(entry.path()),
                    false => drop(files.insert(entry.path(), fs::read(entry.path()).unwrap())),
                }
            }
        }
        files
    }

    /// What git still has, in the list of a checkout or in any commit. It remembers for a month which ones
    /// were the last.
    pub fn contents(&self, checkouts: &[&str]) -> BTreeSet<Vec<u8>> {
        let mut contents = BTreeSet::new();
        for checkout in checkouts {
            // Without its repository, a second checkout is only a folder.
            let is_one = self.path(checkout).join(".git").exists()
                && self.try_git(checkout, &["rev-parse", "HEAD"]);
            if !is_one {
                continue;
            }
            let all = ["rev-list", "--objects", "--all", "--reflog", "HEAD"];
            let mut ids = self.git(checkout, &all);
            ids.extend(self.git(checkout, &["ls-files", "--format=%(objectname)"]));
            let ids = String::from_utf8(ids).unwrap();
            let ids = ids.lines().filter_map(|line| line.split(' ').next());
            let ids: Vec<&str> = ids.collect();
            let mut git = self.command();
            let mut git = git
                .current_dir(self.path(checkout))
                .args(["cat-file", "--batch", "--buffer"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = git.stdin.take().unwrap();
            input.write_all((ids.join("\n") + "\n").as_bytes()).unwrap();
            drop(input);
            let all = git.wait_with_output().unwrap().stdout;
            let mut left = &all[..];
            while !left.is_empty() {
                let end = left.iter().position(|byte| *byte == b'\n').unwrap();
                let head = str::from_utf8(&left[..end]).unwrap();
                left = &left[end + 1..];
                let Some(size) = head.split(' ').nth(2) else {
                    continue;
                };
                let (content, after) = left.split_at(size.parse().unwrap());
                contents.insert(content.to_vec());
                left = &after[1..];
            }
        }
        contents
    }
}

struct Made(PathBuf);

impl Drives for Made {
    fn number(&self, path: &Path) -> io::Result<u64> {
        let is_other = path.starts_with(self.0.join("x"));
        let is_stick = path.starts_with(self.0.join("stick"));
        fs::symlink_metadata(path).map(|_| u64::from(is_other) + 2 * u64::from(is_stick))
    }

    fn top(&self, path: &Path) -> Option<PathBuf> {
        self.tops().into_iter().find(|top| path.starts_with(top))
    }

    fn tops(&self) -> Vec<PathBuf> {
        vec![self.0.join("x")]
    }
}

pub fn about(number: u32) -> About {
    let id = format!("{number:08x}-0000-7000-8000-000000000000");
    About::new(
        id,
        String::new(),
        "a command".into(),
        Path::new("somewhere"),
    )
}

pub fn loss(path: PathBuf, how: How) -> Loss {
    Loss {
        path,
        names: None,
        how,
        is_guess: false,
    }
}

/// What's kept, by the path that it had.
pub fn kept(store: &Store) -> Files {
    let read = |kept: &Kept| (kept.path.clone(), fs::read(&kept.place).unwrap());
    let entries = store.list();
    entries.iter().flat_map(Entry::files).map(read).collect()
}
