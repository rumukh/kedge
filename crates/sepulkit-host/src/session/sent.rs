//! Who vouches for what's written in the folder of a session.
//!
//! Whoever chooses the folder does. If that's the user, the instructions there are as good as their own
//! words. An agent can start others, too, for example in a repository that it has just cloned, and anybody can
//! have written what's in there. So if it leaves the user's project with that, the new session remembers where
//! that project is. Then it knows whose words it reads, also later and elsewhere, and so do those that its own
//! agent starts.
//!
//! That's decided once, when somebody chooses the folder. The one of the user may be gone soon after that: it's
//! often a worktree, and nobody needs that any more when the work is done.

use std::path::{Path, PathBuf};

use sepulkit_link::files;
use serde::{Deserialize, Serialize};

use super::summary::Marks;
use crate::host::Host;

/// An agent has chosen a folder that isn't in the user's project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentFrom {
    /// The one that the user had chosen. `None` if nobody knows it, for example because the agent works on
    /// another device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
}

impl Host {
    /// What a session has to know if the agent of this one chooses its folder. `None` if that's in the user's
    /// project, so it's as if they had chosen it. Blocks.
    pub fn sent_from(&self, agent: Option<&str>, folder: &Path) -> Option<SentFrom> {
        let users_folder = agent.and_then(|session| self.users_folder_in(session));
        let real = files::real_path(folder);
        let real = real.as_deref().unwrap_or(folder);
        let is_theirs = |users: &PathBuf| sepulkit_paths::is_in_project(real, users);
        match users_folder.as_ref().is_some_and(is_theirs) {
            true => None,
            false => Some(SentFrom {
                folder: users_folder,
            }),
        }
    }

    /// `None` if there's no such session here, or if it can't be read.
    fn users_folder_in(&self, session: &str) -> Option<PathBuf> {
        let info = self.info_of(session)?;
        let folder = files::real_path(&info.folder).unwrap_or_else(|_| info.folder.clone());
        let sent_from = Marks::of(&info).sent_from;
        let found = self.in_situation(&folder, sent_from.as_ref(), "", |it| {
            it.users_folder_for_others().map(Path::to_owned)
        });
        // Nobody may know where another program has worked.
        found.filter(|folder| folder.is_absolute())
    }
}
