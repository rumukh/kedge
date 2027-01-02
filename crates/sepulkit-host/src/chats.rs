//! Sessions that aren't about a project: chats.
//!
//! Somebody only wants to ask something, or to have something made, and shouldn't have to choose a folder for that. So
//! each of them gets an empty one from Sepulkit. Nobody has to trust it, because nothing gets in there but by its agent.
//! For the same reason, nothing in there counts as the user's own words.
//!
//! The folder goes together with the last session that has it. Agents can start others, and those work in the same one.
//! If a chat becomes work on a project, and the session moves there, it still has its old folder, because what its agent
//! has made for the user may be in there.
//!
//! The Copilot app has such folders, too. For an agent, there's no difference, but they stay where they are.

use std::{
    cmp::Reverse,
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use sepulkit_core::id::SessionId;
use sepulkit_link::{extension::Along, files, place::CHATS};
use sepulkit_paths::is_in;
use sepulkit_store::SessionInfo;

use crate::{
    host::Host,
    rpc::Fault,
    session::summary::{Marks, project_of},
};

pub struct Chats {
    /// Where Sepulkit's own ones are.
    own: PathBuf,
    /// The same of the Copilot app. In there, each day has a folder.
    copilot: Option<PathBuf>,
    /// Held while somebody finds out whether a folder can go, and while a session begins in one.
    changing: Mutex<()>,
}

impl Chats {
    pub fn new(sepulkit: &Path, copilot: Option<&Path>) -> Self {
        // Somebody may have moved them to another disk, with a link in their place.
        let real = |folder: PathBuf| files::real_path(&folder).unwrap_or(folder);
        Self {
            own: real(sepulkit.join(CHATS)),
            copilot: copilot.map(|copilot| real(copilot.join("chats"))),
            changing: Mutex::new(()),
        }
    }

    /// If this folder is one that Sepulkit has made for a chat, or in one: that one. All of these have to be real.
    pub fn own(&self, folder: &Path) -> Option<PathBuf> {
        inside(&self.own, 1, folder)
    }

    /// The same for the folders of all chats.
    pub fn find(&self, folder: &Path) -> Option<PathBuf> {
        let of_copilot = || inside(self.copilot.as_ref()?, 2, folder);
        self.own(folder).or_else(of_copilot)
    }

    /// Makes a new one. Its name says from when it is.
    pub fn create(&self, today: &str) -> io::Result<NewFolder> {
        fs::create_dir_all(&self.own)?;
        let mut number = 1;
        loop {
            let folder = self.own.join(match number {
                1 => today.to_owned(),
                _ => format!("{today}-{number}"),
            });
            match fs::create_dir(&folder) {
                Ok(()) => return Ok(NewFolder(Some(folder))),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }

    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The one that Sepulkit has made for this session, or for the chat that it's from.
    pub fn of(&self, info: &SessionInfo) -> Option<PathBuf> {
        let marked = Marks::of(info).chat_folder;
        let folder = marked.or_else(|| self.own(&info.folder))?;
        // Somebody may have moved Sepulkit's folder since then. Whatever is there now isn't from this chat.
        self.own(&folder).filter(|own| *own == folder)
    }

    /// Notes what it means for a session that its agent works in this folder from now on.
    pub fn mark(&self, marks: &mut Marks, folder: &Path) {
        marks.is_chat = self.find(folder).is_some();
        marks.project = (!marks.is_chat).then(|| project_of(folder));
        // It may have been a chat before.
        marks.chat_folder = marks.chat_folder.take().or_else(|| self.own(folder));
    }
}

/// The folder so many levels below `parent` that this one is, or that it's in.
fn inside(parent: &Path, levels: usize, folder: &Path) -> Option<PathBuf> {
    let length = parent.components().count() + levels;
    let is_there = is_in(folder, parent) && folder.components().count() >= length;
    is_there.then(|| folder.components().take(length).collect())
}

/// A folder that was just made. If nothing comes of its chat, it goes again.
pub struct NewFolder(Option<PathBuf>);

impl NewFolder {
    pub fn path(&self) -> &Path {
        self.0.as_deref().unwrap_or(Path::new(""))
    }

    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for NewFolder {
    fn drop(&mut self) {
        if let Some(folder) = &self.0 {
            let _ = fs::remove_dir(folder);
        }
    }
}

impl Host {
    /// Whether the agent may work in this folder without asking. It has to be written like the ones from
    /// [`real_path`](files::real_path).
    pub fn is_trusted(&self, folder: &Path) -> bool {
        self.chats.find(folder).is_some() || self.remembered.is_trusted(folder)
    }

    /// The folder because of which that's so.
    pub fn trusted_folder(&self, folder: &Path) -> Option<PathBuf> {
        let trusted = self.remembered.trusted_folder(folder);
        trusted.or_else(|| self.chats.find(folder))
    }

    pub fn new_chat_folder(&self) -> Result<NewFolder, Fault> {
        let today = jiff::Zoned::now().strftime("%Y-%m-%d").to_string();
        let new = self.chats.create(&today);
        new.map_err(|error| Fault::internal(format!("Can't make a folder for this chat: {error}.")))
    }

    /// The folders that have to go with these sessions: those that they've had as chats, and that no other session or
    /// automation needs any more. Blocks, and only counts as long as somebody [holds](Chats::hold) them.
    pub fn chat_folders_to_delete(&self, sessions: &[SessionId]) -> Vec<PathBuf> {
        // If nobody knows who has them, it's better to leave them there.
        let Ok(all) = self.store.list() else {
            return Vec::new();
        };
        let all = all.iter().map(|it| &it.info);
        let (go, stay): (Vec<_>, Vec<_>) = all.partition(|it| sessions.contains(&it.id));
        let mut folders: Vec<PathBuf> = go.iter().filter_map(|it| self.chats.of(it)).collect();
        folders.sort();
        folders.dedup();
        if folders.is_empty() {
            return folders;
        }
        let automations = self.automations.shown.all().into_iter();
        let places = automations.filter_map(|it| it.definition.session.working_directories);
        let places: Vec<_> = places
            .flatten()
            .filter_map(|uri| files::path(&uri))
            .collect();
        let needs_it = |info: &SessionInfo, folder: &Path| {
            is_in(&info.folder, folder) || self.chats.of(info).is_some_and(|it| it == folder)
        };
        folders.retain(|folder| {
            !stay.iter().any(|it| needs_it(it, folder))
                && !places.iter().any(|place| is_in(place, folder))
        });
        folders
    }

    /// Answers [`GOES_ALONG`](sepulkit_link::extension::GOES_ALONG). Blocks.
    pub fn what_goes_along(&self, sessions: &[SessionId]) -> Along {
        /// Nobody reads more of them in a question.
        const MOST: usize = 20;
        let mut found = Vec::new();
        let mut along = Along::default();
        for folder in self.chat_folders_to_delete(sessions) {
            let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
            let before = found.len();
            found.extend(entries.map(|entry| {
                let changed = entry.metadata().and_then(|it| it.modified()).ok();
                let name = entry.file_name().to_string_lossy().into_owned();
                (Reverse(changed), name)
            }));
            if found.len() > before {
                along.folders.push(files::uri(&folder));
            }
        }
        found.sort();
        along.count = found.len();
        along.names = found.into_iter().map(|(_, name)| name).take(MOST).collect();
        along
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_says_whether_it_is_from_a_chat() {
        let root = tempfile::tempdir().unwrap();
        let root = files::real_path(root.path()).unwrap();
        let chats = Chats::new(&root, Some(&root.join("copilot")));
        let new = chats.create("2027-01-02").unwrap();
        let (first, own) = (new.path().to_owned(), root.join("chats"));
        assert_eq!(first, own.join("2027-01-02"));
        let second = chats.create("2027-01-02").unwrap();
        assert_eq!(second.path(), own.join("2027-01-02-2"));
        for folder in [first.clone(), first.join("src/deep")] {
            assert_eq!(chats.own(&folder), Some(first.clone()), "{folder:?}");
        }
        let copilot = root.join("copilot/chats");
        let named = copilot.join("2026-12-31/a-question");
        assert_eq!(chats.own(&named), None, "Sepulkit never deletes that one");
        assert_eq!(chats.find(&named.join("x")), Some(named));
        for folder in [root, own, copilot.join("2026-12-31"), copilot] {
            assert_eq!(chats.find(&folder), None, "{folder:?}");
        }
    }

    #[test]
    fn nothing_is_left_of_a_chat_that_has_not_begun() {
        let root = tempfile::tempdir().unwrap();
        let chats = Chats::new(root.path(), None);
        let new = chats.create("2027-01-02").unwrap();
        let folder = new.path().to_owned();
        drop(new);
        assert!(!folder.exists());
        chats.create("2027-01-02").unwrap().keep();
        assert!(folder.exists());
    }
}
