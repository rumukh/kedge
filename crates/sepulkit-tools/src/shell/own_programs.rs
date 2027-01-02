//! Programs that Sepulkit brings along: `rg`, because agents expect it on every computer, and `sepulkit`
//! itself.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use crate::{paths, process::Variables};

/// The folders with them are at the end of `PATH`, so whatever the user has installed comes first.
///
/// A session remembers what its commands do to `PATH`, but never with these folders. They belong to
/// one version of Sepulkit, and sessions live longer than that. So each command gets them anew, also
/// after one that has replaced all of `PATH`.
#[derive(Clone, Default)]
pub struct OwnPrograms(Vec<String>);

const SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

impl OwnPrograms {
    /// Without folders, or if they aren't there, commands have to do with what's on the computer.
    pub fn new<F: AsRef<Path>>(folders: impl IntoIterator<Item = F>) -> Self {
        let folders = folders.into_iter();
        let folders = folders.filter_map(|folder| paths::real(folder.as_ref()).ok());
        let folders = folders.filter_map(|folder| folder.into_os_string().into_string().ok());
        // Such a name can't be in `PATH`.
        Self(folders.filter(|it| !it.contains(SEPARATOR)).collect())
    }

    pub fn folders(&self) -> Vec<PathBuf> {
        self.0.iter().map(PathBuf::from).collect()
    }

    /// Those for commands that are locked in. `sepulkit` can't reach its host from there, so they don't get it.
    pub fn in_lock(&self) -> Vec<PathBuf> {
        let mut folders = self.folders();
        folders.retain(|it| !it.join("sepulkit.exe").exists());
        folders
    }

    pub fn add_to(&self, variables: &mut Variables) {
        let path = variables.get("PATH").and_then(|path| self.behind(path));
        if let Some(path) = path {
            variables.set("PATH", path);
        }
    }

    /// Does the same with what has changed compared with those.
    pub fn add_to_changes(&self, changes: &mut BTreeMap<String, Option<String>>) {
        if let Some(path) = path_in(changes)
            && let Some(longer) = self.behind(OsStr::new(path))
            && let Ok(longer) = longer.into_string()
        {
            *path = longer;
        }
    }

    /// Wherever they are by now: a command may have added something behind them.
    pub fn remove_from_changes(&self, changes: &mut BTreeMap<String, Option<String>>) {
        if let Some(path) = path_in(changes) {
            let is_other = |folder: &&str| !self.0.iter().any(|own| own == folder);
            let others = path.split(SEPARATOR).filter(is_other);
            *path = others.collect::<Vec<_>>().join(SEPARATOR);
        }
    }

    /// `None` if there's nothing to add, or if `PATH` is empty: somebody wants it like that.
    fn behind(&self, path: &OsStr) -> Option<OsString> {
        if self.0.is_empty() || path.is_empty() {
            return None;
        }
        let mut path = path.to_owned();
        for own in &self.0 {
            path.push(SEPARATOR);
            path.push(own);
        }
        Some(path)
    }
}

fn path_in(changes: &mut BTreeMap<String, Option<String>>) -> Option<&mut String> {
    let is_path = |name: &str| match cfg!(windows) {
        true => name.eq_ignore_ascii_case("PATH"),
        false => name == "PATH",
    };
    let mut changes = changes.iter_mut();
    let (_, path) = changes.find(|(name, _)| is_path(name))?;
    path.as_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_the_folder_everything_stays_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("tools");
        let path = OsStr::new("somewhere");
        for (own_programs, path) in [
            (OwnPrograms::default(), path),
            (OwnPrograms::new([&missing]), path),
            // Commands find nothing at all, and that must be what somebody wants.
            (OwnPrograms::new([folder.path()]), OsStr::new("")),
        ] {
            let mut variables: Variables = [("PATH", path)].into_iter().collect();
            own_programs.add_to(&mut variables);
            assert_eq!(variables.get("PATH"), Some(path));
        }
        let mut variables = Variables::default();
        OwnPrograms::new([folder.path()]).add_to(&mut variables);
        assert_eq!(variables.get("PATH"), None);
    }

    #[test]
    fn several_folders_come_and_go_together() {
        let base = tempfile::tempdir().unwrap();
        let folders = ["a", "b"].map(|name| base.path().join(name));
        folders
            .iter()
            .for_each(|it| std::fs::create_dir(it).unwrap());
        let own_programs = OwnPrograms::new(&folders);
        let mut changes = BTreeMap::from([("PATH".to_owned(), Some("usual".to_owned()))]);
        own_programs.add_to_changes(&mut changes);
        let path = changes["PATH"].clone().unwrap();
        assert_eq!(path.split(SEPARATOR).count(), 3);
        assert!(path.starts_with("usual"));
        own_programs.remove_from_changes(&mut changes);
        assert_eq!(changes["PATH"].as_deref(), Some("usual"));
    }
}
