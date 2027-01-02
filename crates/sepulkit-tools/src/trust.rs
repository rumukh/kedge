//! What an agent may never change without approval.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
};

use crate::paths;

/// The files and folders that decide what an agent may do and what it's told. It may only change
/// them with approval, wherever they are.
#[derive(Clone, Default)]
pub struct OwnSettings {
    all: Arc<[PathBuf]>,
    /// Those of them with keys and passwords of the user. An agent may only read them with approval, too.
    keys: Arc<[PathBuf]>,
}

/// Those that count right now. All tools share them, and they can be replaced at any time.
#[derive(Default)]
pub struct CurrentSettings(RwLock<OwnSettings>);

impl CurrentSettings {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self(RwLock::new(OwnSettings::new(paths)))
    }

    /// Whoever checks something should get them only once, so that they don't change in between.
    pub fn get(&self) -> OwnSettings {
        let settings = self.0.read().unwrap_or_else(PoisonError::into_inner);
        settings.clone()
    }

    pub fn replace(&self, paths: Vec<PathBuf>) {
        // This looks at the disk, so nobody should have to wait for it.
        let new = OwnSettings::new(paths);
        self.change(|now| now.all = new.all);
    }

    /// From now on, these are those with keys.
    pub fn set_keys(&self, files: Vec<PathBuf>) {
        self.change(|now| now.keys = files.into());
    }

    fn change(&self, change: impl FnOnce(&mut OwnSettings)) {
        change(&mut self.0.write().unwrap_or_else(PoisonError::into_inner));
    }
}

impl OwnSettings {
    pub fn new(mut paths: Vec<PathBuf>) -> Self {
        // One that doesn't exist yet may become a link later, or stop being one.
        let real = paths.iter().filter_map(|path| paths::target(path).ok());
        let real: Vec<_> = real.filter(|path| !paths.contains(path)).collect();
        paths.extend(real);
        Self {
            all: paths.into(),
            keys: Arc::default(),
        }
    }

    /// The files with keys and passwords.
    pub fn keys(&self) -> &[PathBuf] {
        &self.keys
    }

    /// Whether a path leads to one of those.
    pub fn has_key(&self, path: &Path) -> bool {
        let is_it = |target: PathBuf| self.keys.iter().any(|key| paths::is_in(&target, key));
        !self.keys.is_empty() && paths::target(path).is_ok_and(is_it)
    }

    /// Whether a path is one of them, or in one of them.
    pub fn contain(&self, target: &Path) -> bool {
        self.all.iter().any(|own| paths::is_in(target, own))
    }

    /// Whether a folder has one of them in it.
    pub fn are_in(&self, folder: &Path) -> bool {
        self.all.iter().any(|own| paths::is_in(own, folder))
    }

    /// Whether a folder is the one that some of them are in, such as `~/.copilot`. Whatever is put there
    /// can be one of them.
    pub fn are_right_in(&self, folder: &Path) -> bool {
        let is_it = |parent: &Path| paths::is_in(folder, parent) && paths::is_in(parent, folder);
        self.all.iter().any(|own| own.parent().is_some_and(is_it))
    }

    /// Whether it's worth finding out where a path leads. That takes much longer than this.
    pub fn may_contain(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        let names = self.all.iter().flat_map(|own| [own.parent(), Some(own)]);
        let mut names = names.filter_map(|path| path?.file_name());
        names.any(|name| path.contains(&name.to_string_lossy().to_lowercase()))
    }
}

/// Words that a model has chosen, in a question that Sepulkit asks. The user has to see where they begin
/// and end. Otherwise the name of a file could go on like something that Sepulkit says.
pub fn quote(words: &str) -> String {
    format!("`{}`", words.replace('`', "'"))
}

/// Why the user has to agree before anyone looks at a path on another computer. `name` is what it's
/// called, if it has a name.
pub fn away(name: &str, is_trusted: bool) -> String {
    let untrusted = match is_trusted {
        true => String::new(),
        false => format!("{UNTRUSTED} "),
    };
    let name = match name {
        "" => String::new(),
        name => format!(" ({})", quote(name)),
    };
    format!(
        "{untrusted}This is on another computer{name}, and Windows may sign in there with your \
         account. So Sepulkit hasn't looked at it yet."
    )
}

/// It leads there now, but didn't when it was checked.
pub const MOVED_AWAY: &str = "this leads to another computer now, and the user has to agree to that \
                              first. Call it again.";

pub const MOVED_TO_KEYS: &str = "this leads to a file with keys of the user now, and the user has to agree to \
                                 that first. Call it again.";

pub const UNTRUSTED: &str = "This folder isn't trusted.";
pub const OWN: &str = "This changes Sepulkit's own settings or instructions.";
pub const KEYS: &str = "This reads keys or passwords that you've given to Sepulkit.";
