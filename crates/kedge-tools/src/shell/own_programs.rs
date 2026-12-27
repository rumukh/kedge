//! Programs that Kedge brings along, because agents expect them on every computer. So far, that's
//! only `rg`.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::Path,
};

use crate::{paths, process::Variables};

/// The folder with them is at the end of `PATH`, so whatever the user has installed comes first.
///
/// A session remembers what its commands do to `PATH`, but never with this folder. It belongs to one
/// version of Kedge, and sessions live longer than that. So each command gets it anew, also after one
/// that has replaced all of `PATH`.
#[derive(Clone, Default)]
pub struct OwnPrograms(Option<String>);

const SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

impl OwnPrograms {
    /// Without a folder, or if it isn't there, commands have to do with what's on the computer.
    pub fn new(folder: Option<&Path>) -> Self {
        let folder = folder.and_then(|folder| paths::real(folder).ok());
        let folder = folder.as_deref().and_then(Path::to_str);
        // Such a name can't be in `PATH`.
        let folder = folder.filter(|folder| !folder.contains(SEPARATOR));
        Self(folder.map(Into::into))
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

    /// Wherever it is by now: a command may have added something behind it.
    pub fn remove_from_changes(&self, changes: &mut BTreeMap<String, Option<String>>) {
        if let Some(path) = path_in(changes)
            && let Some(own) = &self.0
        {
            let others = path.split(SEPARATOR).filter(|folder| folder != own);
            *path = others.collect::<Vec<_>>().join(SEPARATOR);
        }
    }

    /// `None` if there's nothing to add, or if `PATH` is empty: somebody wants it like that.
    fn behind(&self, path: &OsStr) -> Option<OsString> {
        let own = self.0.as_ref().filter(|_| !path.is_empty())?;
        let mut path = path.to_owned();
        path.push(SEPARATOR);
        path.push(own);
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
            (OwnPrograms::new(None), path),
            (OwnPrograms::new(Some(&missing)), path),
            // Commands find nothing at all, and that must be what somebody wants.
            (OwnPrograms::new(Some(folder.path())), OsStr::new("")),
        ] {
            let mut variables: Variables = [("PATH", path)].into_iter().collect();
            own_programs.add_to(&mut variables);
            assert_eq!(variables.get("PATH"), Some(path));
        }
        let mut variables = Variables::default();
        OwnPrograms::new(Some(folder.path())).add_to(&mut variables);
        assert_eq!(variables.get("PATH"), None);
    }
}
