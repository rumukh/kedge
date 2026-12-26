//! When a change to a file needs the user's approval.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use kedge_core::tool::Workplace;

use crate::paths;

/// The files and folders in which Kedge keeps what it's allowed to do. An agent may only change
/// them with approval, wherever they are.
#[derive(Clone, Default)]
pub struct OwnSettings(Arc<[PathBuf]>);

impl OwnSettings {
    pub fn new(paths: Vec<PathBuf>) -> Self {
        // They may not exist yet.
        let real = |path: PathBuf| paths::target(&path).unwrap_or(path);
        Self(paths.into_iter().map(real).collect())
    }

    /// Whether a path is one of them, or in one of them.
    pub fn contain(&self, target: &Path) -> bool {
        self.0.iter().any(|own| target.starts_with(own))
    }

    /// Why the user has to approve a change to a file. `target` is where the path really leads.
    pub fn why_ask(&self, target: &Path, place: &Workplace) -> Option<String> {
        if self.contain(target) {
            return Some("This changes Kedge's own settings.".into());
        }
        if !place.trusted {
            return Some(UNTRUSTED.into());
        }
        let is_inside = paths::real(&place.folder).is_ok_and(|folder| target.starts_with(folder));
        (!is_inside).then(|| format!("{} is outside the trusted folder.", target.display()))
    }
}

pub const UNTRUSTED: &str = "This folder isn't trusted.";
