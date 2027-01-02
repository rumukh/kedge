//! What programs leave behind for themselves, such as `__pycache__` or `node_modules`.
//!
//! It counts as if Git ignored it, also in a repository that doesn't say so. Otherwise, a test in Python would be out of
//! date as soon as it has run, because the next one compiles the same files again.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::Path,
};

use sepulkit_core::time::Timestamp;

use crate::look::{Name, path_of};

/// So much can lie between the start of a cache and the moment in which its folder gets it. Some are made under another
/// name first. In milliseconds.
const COMING: u64 = 100;

/// Python compiles what it runs, right next to the source. So that doesn't even count if somebody has committed it.
pub fn is_compiled(name: &str) -> bool {
    name.split('/').any(|part| part == "__pycache__")
}

/// Those of these new files that aren't in a cache. For some of them, what else is in there shows that it's one.
pub fn without_caches(new: Vec<Name>, top: &Path) -> Vec<Name> {
    let mut folders: BTreeMap<&str, Vec<OsString>> = BTreeMap::new();
    for name in &new {
        for (folder, inside) in parents(name) {
            let is_known = folders.contains_key(folder);
            folders.entry(folder).or_default().push(inside.into());
            if is_known {
                break;
            }
        }
    }
    let is_cache = |folder: &str, inside: &[OsString]| {
        sepulkit_saved::is_built(&path_of(folder, top), inside, false)
    };
    let caches = folders
        .iter()
        .filter(|(folder, inside)| is_cache(folder, inside));
    let caches: BTreeSet<&str> = caches.map(|(folder, _)| *folder).collect();
    let is_outside = |name: &&Name| !parents(name).any(|(folder, _)| caches.contains(folder));
    new.iter().filter(is_outside).cloned().collect()
}

/// Each folder that a file is in, and what it's in there. The top isn't one of them.
fn parents(name: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut rest = name;
    std::iter::from_fn(move || {
        let (folder, inside) = rest.rsplit_once('/')?;
        rest = folder;
        Some((folder, inside))
    })
}

/// Whether the last thing that has come into a folder is a cache. `at` is when something has come or gone there the last
/// time.
pub fn has_just_come(folder: &Path, at: Timestamp) -> bool {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    let new = all.filter(|entry| {
        let about = entry.metadata().ok().filter(|about| about.is_dir());
        let made = about
            .and_then(|about| about.created().ok())
            .map(Timestamp::from);
        made.is_some_and(|made| made.0 + COMING >= at.0)
    });
    let mut new = new.map(|entry| entry.path());
    new.any(|folder| {
        let inside = fs::read_dir(&folder).into_iter().flatten().flatten();
        let inside: Vec<OsString> = inside.map(|entry| entry.file_name()).collect();
        sepulkit_saved::is_built(&folder, &inside, false)
    })
}
