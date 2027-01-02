//! The same with a real project on the disk, and with the real Git.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use sepulkit_changes::{
    disk::{self, Disk, Wish},
    git::{self, Checkout, Problem, Stop},
    look::{Commit, Name, OnDisk, Project, Status, Times, Written, name_of},
    rules::Undone,
    state::State,
};
use sepulkit_core::time::Timestamp;
use sepulkit_saved::Store;
use sepulkit_tools::Hidden;
use tempfile::TempDir;

use crate::world::{Git, World};

pub struct Real {
    checkout: Checkout,
    top: PathBuf,
    commits: Vec<String>,
    /// The safety net.
    net: Store,
    _folders: [TempDir; 2],
}

/// Git with no settings but those of the repository.
pub fn git() -> git::Git {
    Arc::new(|| {
        let mut git = Command::new("git");
        let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
        git.env("GIT_CONFIG_GLOBAL", nothing);
        git.env("GIT_CONFIG_NOSYSTEM", "1");
        git
    })
}

impl Real {
    /// `on_windows` makes Git write `\r\n` to the disk, which works everywhere.
    pub fn new(on_windows: bool) -> Self {
        let folder = || match env::var_os("SEPULKIT_WORLDS") {
            Some(place) => TempDir::new_in(place).unwrap(),
            None => TempDir::new().unwrap(),
        };
        let (folder, saved) = (folder(), folder());
        let top = sepulkit_paths::real(folder.path()).unwrap();
        let run = |arguments: &[&str]| run(&top, arguments);
        run(&["init", "-q", "-b", "main", "--template="]);
        let settings = top.join(".git/config");
        let more = format!(
            "{}\n[user]\n\tname = a\n\temail = a@example.com\n[core]\n\tautocrlf = {on_windows}\n\tsafecrlf = false\n\
             [gc]\n\tauto = 0\n",
            fs::read_to_string(&settings).unwrap()
        );
        fs::write(settings, more).unwrap();
        let checkout = Checkout::of(&top, git(), Stop::default()).unwrap();
        Self {
            checkout,
            top,
            commits: Vec::new(),
            net: Store::new(saved.path().join("saved")),
            _folders: [folder, saved],
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.top.join(name)
    }

    fn run(&self, arguments: &[&str]) -> String {
        run(&self.top, arguments)
    }

    fn head(&self) -> String {
        let commit = fs::read_to_string(self.path(".git/refs/heads/main"));
        commit.unwrap().trim().to_owned()
    }
}

pub fn run(folder: &Path, arguments: &[&str]) -> String {
    let mut git = git()();
    git.args(arguments).current_dir(folder).stdin(Stdio::null());
    let output = git.output().unwrap();
    let problem = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {arguments:?}: {problem}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// One that's filled already, with its commits. There's one for each name.
type Filled = (&'static str, TempDir, Vec<String>);
static FILLED: Mutex<Vec<Filled>> = Mutex::new(Vec::new());

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(fs::copy(entry.path(), to).unwrap()),
        }
    }
}

/// Everything in a folder, by its path from there on.
fn names_in(folder: &Path, before: &str, names: &mut Vec<Name>) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{before}{}", entry.file_name().to_str().unwrap());
        match entry.file_type().unwrap().is_dir() {
            true if name == ".git" => {}
            true => names_in(&entry.path(), &format!("{name}/"), names),
            false => names.push(name.into()),
        }
    }
}

impl World for Real {
    fn prepare(&mut self, name: &'static str, fill: &dyn Fn(&mut Self)) {
        let mut all = FILLED.lock().unwrap();
        if let Some((_, folder, commits)) = all.iter().find(|(it, ..)| *it == name) {
            copy(folder.path(), &self.top);
            self.commits.clone_from(commits);
            return;
        }
        fill(self);
        let folder = TempDir::new().unwrap();
        copy(&self.top, folder.path());
        all.push((name, folder, self.commits.clone()));
    }

    fn wait(&mut self, millis: u64) {
        thread::sleep(Duration::from_millis(millis));
    }

    fn rest(&mut self) {
        // Long enough to notice whoever takes an old time for a new one.
        self.wait(1_500);
    }

    fn text(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path(name)).ok()
    }

    fn names(&self) -> Vec<Name> {
        let mut names = Vec::new();
        names_in(&self.top, "", &mut names);
        names.sort();
        names
    }

    fn write(&mut self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn replace(&mut self, name: &str, text: &str) {
        self.write(&format!("{name}~"), text);
        fs::rename(self.path(&format!("{name}~")), self.path(name)).unwrap();
    }

    fn copy(&mut self, from: &str, to: &str) {
        let text = self.text(from).unwrap();
        if self.text(to).is_some_and(|it| it.len() == text.len()) {
            // Git only compares whole seconds and the size. So if both are the same, it doesn't see a copy.
            return self.write(to, &text);
        }
        let path = self.path(to);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(self.path(from), path).unwrap();
    }

    fn copies_keep_time(&self) -> bool {
        cfg!(windows)
    }

    fn delete(&mut self, name: &str) {
        let _ = fs::remove_file(self.path(name));
    }

    fn delete_folder(&mut self, name: &str) {
        fs::remove_dir_all(self.path(name)).unwrap();
    }

    fn top(&self) -> String {
        name_of(&self.top, &self.top).into()
    }

    fn undo(&mut self, wish: &Wish, hidden: &Hidden) -> Option<Result<Undone, disk::Problem>> {
        let (path, before) = (self.path(wish.name), self.text(wish.name));
        let disk = Disk {
            git: git(),
            net: &self.net,
            hidden,
        };
        let done = disk.undo(wish);
        // It can only be saved if it was there.
        let kept = self.net.list().into_iter().find(|it| {
            let id = done.as_ref().map(|done| &*done.id);
            id.is_ok_and(|id| it.about.id == *id)
        });
        let kept = kept.as_ref().and_then(|it| it.files().next());
        let kept = kept.map(|it| fs::read_to_string(&it.place).unwrap());
        assert!(
            done.is_err() || kept == before,
            "{}: {kept:?}",
            path.display()
        );
        Some(done)
    }

    fn git(&mut self, what: Git) {
        match what {
            Git::Commit => {
                self.run(&["add", "-A"]);
                self.run(&["commit", "-q", "--allow-empty", "-m", "x"]);
                self.commits.push(self.head());
            }
            Git::Branch(files) => {
                let here = self.head();
                for (name, text) in files {
                    self.write(name, text);
                }
                self.git(Git::Commit);
                self.run(&["reset", "-q", "--hard", &here]);
            }
            // It doesn't care about other files that have changed, as long as they aren't the same ones.
            Git::GoTo(commit) => {
                let mut git = git()();
                git.args(["merge", "-q", "-m", "merge", &self.commits[commit]]);
                let merged = git.current_dir(&self.top).output().unwrap();
                if !merged.status.success() {
                    let mut git = self::git()();
                    let _ = git
                        .args(["merge", "--abort"])
                        .current_dir(&self.top)
                        .output();
                }
            }
            Git::Stash => drop(self.run(&["stash", "-q"])),
            Git::Pop => {
                let mut git = git()();
                let _ = git
                    .args(["stash", "pop", "-q"])
                    .current_dir(&self.top)
                    .output();
            }
            Git::Restore(name) => {
                let mut git = git()();
                let _ = git
                    .args(["checkout", "-q", "HEAD", "--", name])
                    .current_dir(&self.top)
                    .output();
            }
        }
    }
}

impl Project for Real {
    type Error = Problem;

    fn now(&self) -> Timestamp {
        self.checkout.now()
    }

    fn status(&mut self) -> Result<Status, Problem> {
        self.checkout.status()
    }

    fn in_commit(&mut self, commit: &Commit, names: &[Name]) -> Result<Vec<State>, Problem> {
        self.checkout.in_commit(commit, names)
    }

    fn between(&mut self, old: &Commit, new: &Commit) -> Result<Vec<Name>, Problem> {
        self.checkout.between(old, new)
    }

    fn on_disk(&mut self, files: &[(&Name, Option<&OnDisk>)]) -> Result<Vec<OnDisk>, Problem> {
        self.checkout.on_disk(files)
    }

    fn times(&mut self, name: &str, is_gone: bool) -> Times {
        self.checkout.times(name, is_gone)
    }

    fn written_since(&mut self, since: Timestamp) -> Result<Written, Problem> {
        self.checkout.written_since(since)
    }
}
