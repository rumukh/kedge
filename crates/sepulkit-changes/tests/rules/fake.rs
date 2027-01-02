//! A project that isn't there, with a clock that only moves when somebody says so.

use std::{
    collections::{BTreeMap, BTreeSet},
    convert::Infallible,
};

use sepulkit_changes::{
    look::{Commit, Name, OnDisk, Project, Status, Times, Written},
    state::{File, State},
};
use sepulkit_core::time::Timestamp;

use crate::world::{Git, World};

type Tree = BTreeMap<Name, String>;

#[derive(Clone, Debug)]
pub struct Fake {
    now: u64,
    files: BTreeMap<Name, OnFakeDisk>,
    /// When each folder was made, and when something has come or gone in there.
    folders: BTreeMap<Name, (u64, u64)>,
    commits: Vec<Tree>,
    head: Option<usize>,
    stash: Vec<BTreeMap<Name, Option<String>>>,
    /// Git writes `\r\n` to the disk.
    on_windows: bool,
    copies_keep_time: bool,
}

#[derive(Clone, Debug)]
struct OnFakeDisk {
    text: String,
    written: u64,
    born: u64,
}

fn is_ignored(name: &str) -> bool {
    name.starts_with("target/") || is_compiled(name)
}

/// The repository doesn't say anything about these.
pub fn is_compiled(name: &str) -> bool {
    name.contains("__pycache__/")
}

impl Fake {
    pub fn new(on_windows: bool) -> Self {
        Self {
            now: 1_000_000_000,
            files: BTreeMap::new(),
            folders: BTreeMap::from([("".into(), (0, 0))]),
            commits: Vec::new(),
            head: None,
            stash: Vec::new(),
            on_windows,
            copies_keep_time: true,
        }
    }

    /// As everywhere else.
    pub fn with_own_times(mut self) -> Self {
        self.copies_keep_time = false;
        self
    }

    /// From an archive that was made in another time zone.
    pub fn unpack(&mut self, name: &str, text: &str) {
        self.replace(name, text);
        self.files.get_mut(name).unwrap().written += 7_200_000;
    }

    fn tree(&self) -> Tree {
        self.head
            .map(|at| self.commits[at].clone())
            .unwrap_or_default()
    }

    fn as_kept(&self, text: &str) -> String {
        match self.on_windows {
            true => text.replace("\r\n", "\n"),
            false => text.into(),
        }
    }

    fn as_written(&self, text: &str) -> String {
        match self.on_windows {
            true => text.replace('\n', "\r\n"),
            false => text.into(),
        }
    }

    /// The names of all folders that a file is in, the nearest first.
    fn folders_of(name: &str) -> Vec<Name> {
        let mut folders = Vec::new();
        let mut rest = name;
        while let Some((folder, _)) = rest.rsplit_once('/') {
            folders.push(folder.into());
            rest = folder;
        }
        folders.push("".into());
        folders
    }

    /// The time that a file gets. Most systems only look at the clock now and then for that.
    fn on_disk_now(&self) -> u64 {
        const TICK: u64 = 16;
        self.now - self.now % TICK
    }

    fn touch_folder(&mut self, name: &str) {
        let now = self.on_disk_now();
        for folder in Self::folders_of(name) {
            if let Some((_, written)) = self.folders.get_mut(&folder) {
                *written = now;
                break;
            }
            // A new one has come into the next one.
            self.folders.insert(folder, (now, now));
        }
    }

    /// Like Git does it: the old one goes, and a new one comes.
    fn check_out(&mut self, name: &str, text: Option<&String>) {
        let is_same = match (self.files.get(name), text) {
            (Some(file), Some(text)) => self.as_kept(&file.text) == *text,
            (None, None) => true,
            _ => false,
        };
        if is_same {
            return;
        }
        match text {
            Some(text) => {
                let text = self.as_written(text);
                self.replace(name, &text);
            }
            None => self.delete(name),
        }
    }

    fn go_to(&mut self, commit: usize) {
        let (old, new) = (self.tree(), self.commits[commit].clone());
        let names: BTreeSet<Name> = old.keys().chain(new.keys()).cloned().collect();
        for name in names {
            if old.get(&name) != new.get(&name) {
                self.check_out(&name, new.get(&name));
            }
        }
        self.head = Some(commit);
    }

    /// What the next commit would have.
    fn all(&self) -> Tree {
        let files = self.files.iter().filter(|(name, _)| !is_ignored(name));
        files
            .map(|(name, file)| (name.clone(), self.as_kept(&file.text)))
            .collect()
    }
}

impl World for Fake {
    fn wait(&mut self, millis: u64) {
        self.now += millis;
    }

    fn rest(&mut self) {
        self.now += 3_600_000;
    }

    fn set_back(&mut self, millis: u64) {
        self.now -= millis;
    }

    fn text(&self, name: &str) -> Option<String> {
        self.files.get(name).map(|file| file.text.clone())
    }

    fn names(&self) -> Vec<Name> {
        self.files.keys().cloned().collect()
    }

    fn write(&mut self, name: &str, text: &str) {
        let now = self.on_disk_now();
        match self.files.get_mut(name) {
            Some(file) => {
                file.text = text.into();
                file.written = now;
            }
            None => self.replace(name, text),
        }
    }

    fn replace(&mut self, name: &str, text: &str) {
        let now = self.on_disk_now();
        let file = OnFakeDisk {
            text: text.into(),
            written: now,
            born: now,
        };
        self.files.insert(name.into(), file);
        self.touch_folder(name);
    }

    fn copy(&mut self, from: &str, to: &str) {
        let original = self.files[from].clone();
        self.write(to, &original.text);
        if self.copies_keep_time {
            self.files.get_mut(to).unwrap().written = original.written;
        }
    }

    fn copies_keep_time(&self) -> bool {
        self.copies_keep_time
    }

    fn delete(&mut self, name: &str) {
        if self.files.remove(name).is_some() {
            self.touch_folder(name);
        }
    }

    fn delete_folder(&mut self, name: &str) {
        let inside = format!("{name}/");
        self.files.retain(|file, _| !file.starts_with(&inside));
        self.folders
            .retain(|folder, _| !format!("{folder}/").starts_with(&inside));
        self.touch_folder(name);
    }

    fn git(&mut self, what: Git) {
        match what {
            Git::Commit => {
                self.commits.push(self.all());
                self.head = Some(self.commits.len() - 1);
            }
            Git::Branch(files) => {
                let mut tree = self.tree();
                for (name, text) in files {
                    tree.insert((*name).into(), text.clone());
                }
                self.commits.push(tree);
            }
            Git::GoTo(commit) => self.go_to(commit),
            Git::Stash => {
                let tree = self.tree();
                let mut stashed = BTreeMap::new();
                for (name, text) in &tree {
                    let now = self.files.get(name).map(|file| self.as_kept(&file.text));
                    if now.as_ref() != Some(text) {
                        stashed.insert(name.clone(), now);
                        self.check_out(name, Some(text));
                    }
                }
                if !stashed.is_empty() {
                    self.stash.push(stashed);
                }
            }
            Git::Pop => {
                for (name, text) in self.stash.pop().unwrap_or_default() {
                    self.check_out(&name, text.as_ref());
                }
            }
            Git::Restore(name) => {
                let tree = self.tree();
                self.check_out(name, tree.get(name));
            }
        }
    }
}

impl Project for Fake {
    type Error = Infallible;

    fn now(&self) -> Timestamp {
        Timestamp(self.now)
    }

    fn status(&mut self) -> Result<Status, Infallible> {
        let (tree, all) = (self.tree(), self.all());
        let names: BTreeSet<&Name> = tree.keys().chain(all.keys()).collect();
        let is_other = |name: &&&Name| tree.get(**name) != all.get(**name);
        Ok(Status {
            commit: self.head.map(|at| at.to_string().into()),
            files: names
                .iter()
                .filter(is_other)
                .map(|it| (*it).clone())
                .collect(),
        })
    }

    fn in_commit(&mut self, commit: &Commit, names: &[Name]) -> Result<Vec<State>, Infallible> {
        let tree = commit
            .as_ref()
            .map(|at| &self.commits[at.parse::<usize>().unwrap()]);
        let state = |name: &Name| tree?.get(name).map(|text| File::in_git(text.as_bytes()));
        Ok(names.iter().map(state).collect())
    }

    fn between(&mut self, old: &Commit, new: &Commit) -> Result<Vec<Name>, Infallible> {
        let tree = |commit: &Commit| match commit {
            Some(at) => self.commits[at.parse::<usize>().unwrap()].clone(),
            None => Tree::new(),
        };
        let (old, new) = (tree(old), tree(new));
        let names: BTreeSet<&Name> = old.keys().chain(new.keys()).collect();
        let names = names
            .into_iter()
            .filter(|name| old.get(*name) != new.get(*name));
        Ok(names.cloned().collect())
    }

    fn on_disk(&mut self, files: &[(&Name, Option<&OnDisk>)]) -> Result<Vec<OnDisk>, Infallible> {
        let read = |(name, _): &(&Name, Option<&OnDisk>)| match self.files.get(*name) {
            Some(file) => OnDisk {
                state: Some(File::on_disk(file.text.as_bytes())),
                size: file.text.len() as u64,
                written: Some(Timestamp(file.written)),
                is_too_new: false,
            },
            None => OnDisk::default(),
        };
        Ok(files.iter().map(read).collect())
    }

    fn times(&mut self, name: &str, is_gone: bool) -> Times {
        if is_gone {
            let folders = Self::folders_of(name);
            let about = folders.iter().find_map(|folder| self.folders.get(folder));
            return Times {
                changed: about.map(|(_, written)| Timestamp(*written)),
                born: None,
            };
        }
        let file = &self.files[name];
        Times {
            changed: Some(Timestamp(file.written)),
            born: Some(Timestamp(file.born)),
        }
    }

    fn written_since(&mut self, since: Timestamp) -> Result<Written, Infallible> {
        let tree = self.tree();
        let files = self
            .files
            .iter()
            .filter(|(name, _)| tree.contains_key(*name));
        let files = files.filter(|(_, file)| file.written >= since.0);
        // Git doesn't know folders in which there's nothing else.
        let names = tree
            .keys()
            .chain(self.files.keys().filter(|name| !is_ignored(name)));
        let known: BTreeSet<Name> = names.flat_map(|name| Self::folders_of(name)).collect();
        let folders = self.folders.iter().filter(|(_, (_, at))| *at >= since.0);
        let folders = folders.filter(|(folder, _)| known.contains(*folder));
        let is_compiled = |folder: &str, at: u64| {
            let inside = format!("{folder}/__pycache__");
            let made = self.folders.get(inside.trim_start_matches('/'));
            made.is_some_and(|(made, _)| *made >= at)
        };
        let folders = folders.filter(|(folder, (_, at))| !is_compiled(folder, *at));
        Ok(Written {
            files: files
                .map(|(name, file)| (name.clone(), Timestamp(file.written)))
                .collect(),
            folders: folders
                .map(|(folder, (_, at))| (folder.clone(), Timestamp(*at)))
                .collect(),
        })
    }
}
