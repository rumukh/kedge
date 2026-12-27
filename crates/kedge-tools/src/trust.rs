//! When a change to a file needs the user's approval.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use kedge_core::tool::Workplace;

use crate::paths;

/// The files and folders that decide what an agent may do and what it's told. It may only change
/// them with approval, wherever they are.
#[derive(Clone, Default)]
pub struct OwnSettings(Arc<[PathBuf]>);

impl OwnSettings {
    pub fn new(mut paths: Vec<PathBuf>) -> Self {
        // One that doesn't exist yet may become a link later, or stop being one.
        let real = paths.iter().filter_map(|path| paths::target(path).ok());
        let real: Vec<_> = real.filter(|path| !paths.contains(path)).collect();
        paths.extend(real);
        Self(paths.into())
    }

    /// Whether a path is one of them, or in one of them.
    pub fn contain(&self, target: &Path) -> bool {
        self.0.iter().any(|own| paths::is_in(target, own))
    }

    /// Whether a folder has one of them in it.
    pub fn are_in(&self, folder: &Path) -> bool {
        self.0.iter().any(|own| paths::is_in(own, folder))
    }

    /// Whether it's worth finding out where a path leads. That takes much longer than this.
    pub fn may_contain(&self, path: &str) -> bool {
        let path = path.to_lowercase();
        let mut names = self.0.iter().filter_map(|own| own.file_name());
        names.any(|name| path.contains(&name.to_string_lossy().to_lowercase()))
    }

    /// Why the user has to approve a change to a file. `target` is where the path really leads.
    pub fn why_ask(&self, target: &Path, place: &Workplace) -> Option<String> {
        if self.contain(target) {
            return Some(OWN.into());
        }
        if !place.trusted {
            return Some(UNTRUSTED.into());
        }
        let folder = paths::real(&place.folder);
        let is_inside = folder.is_ok_and(|folder| paths::is_in(target, &folder));
        (!is_inside).then(|| format!("{} is outside the project.", target.display()))
    }
}

pub const UNTRUSTED: &str = "This folder isn't trusted.";
pub const OWN: &str = "This changes Kedge's own settings or instructions.";
