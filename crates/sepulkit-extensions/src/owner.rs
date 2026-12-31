//! Whose state it is.

use std::{path::Path, sync::Arc};

use sepulkit_core::id::SessionId;

/// Everything that an extension remembers belongs to a session, to a project, or to all sessions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    All,
    /// All sessions of a project share it, also later ones.
    Project(Arc<str>),
    Session(SessionId),
}

/// The ID of a session can't start like this.
const PROJECT: &str = "project:";

impl Owner {
    /// The one of the project with this folder. Whoever moves it somewhere else has a new project.
    pub fn project(folder: &Path) -> Self {
        let folder = folder.to_string_lossy();
        let folder = folder.trim_end_matches(std::path::is_separator);
        // Windows doesn't care how people spell it.
        Self::Project(match cfg!(windows) {
            true => folder.replace('/', "\\").to_lowercase().into(),
            false => folder.into(),
        })
    }

    /// What it's called in the engine and on the disk.
    pub fn name(&self) -> String {
        match self {
            Self::All => String::new(),
            Self::Project(folder) => format!("{PROJECT}{folder}"),
            Self::Session(id) => id.to_string(),
        }
    }

    pub fn read(name: &str) -> Option<Self> {
        Some(match name.strip_prefix(PROJECT) {
            Some(folder) => Self::Project(folder.into()),
            None if name.is_empty() => Self::All,
            None => Self::Session(SessionId(name.parse().ok()?)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_can_be_read_again() {
        let owners = [
            Owner::All,
            Owner::project(Path::new("/projects/shop")),
            Owner::Session(SessionId::new()),
        ];
        for owner in owners {
            assert_eq!(Owner::read(&owner.name()), Some(owner));
        }
        assert_eq!(Owner::read("somebody"), None);
    }

    #[test]
    fn a_project_is_the_same_however_its_folder_is_written() {
        let project = |folder: &str| Owner::project(Path::new(folder));
        assert_eq!(project("/projects/shop/"), project("/projects/shop"));
        assert_ne!(project("/projects/shop"), project("/projects/shop/web"));
        if cfg!(windows) {
            assert_eq!(project("C:\\Shop"), project("c:/shop/"));
        }
    }
}
