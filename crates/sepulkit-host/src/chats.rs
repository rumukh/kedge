//! Sessions that aren't about a project: chats.
//!
//! Somebody only wants to ask something, or to have something made, and shouldn't have to choose a folder for that. So
//! each of them gets an empty one from Sepulkit. Nobody has to trust it, because nothing gets in there but by its agent.
//! For the same reason, nothing in there counts as the user's own words.
//!
//! The folder goes together with the last session that has it. Agents can start others, and those work in the same one.
//! If a chat becomes work on a project, and the session moves there, it still has its old folder, because what its agent
//! has made for the user may be in there. That's also why nothing in there ever goes by itself: if the folder isn't
//! empty, it only goes once the user has heard what's in it, see
//! [`DeleteSession`](sepulkit_link::extension::DeleteSession). Otherwise it stays, even if no session has it any more.
//!
//! An automation that isn't about a project has such a folder as well. All of its runs work there, so each of them finds
//! what the last one has left.
//!
//! The Copilot app has such folders, too. For an agent, there's no difference, but they stay where they are.

use std::{
    cmp::Reverse,
    fs, io, iter,
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use ahp_types::state::AutomationEntry;
use sepulkit_core::id::SessionId;
use sepulkit_import::Source;
use sepulkit_link::{
    automations::DefinitionExtra,
    extension::Along,
    files,
    names::id_of,
    place::{CHATS, LEAVING},
};
use sepulkit_paths::is_in;
use sepulkit_store::{Obstacle, SessionInfo, look_for_obstacle, remove_folder};

use crate::{
    host::Host,
    names,
    rpc::Fault,
    session::summary::{Marks, has_gone_on, project_of},
};

pub struct Chats {
    /// Where Sepulkit's own ones are.
    own: PathBuf,
    /// The same of the Copilot app. In there, each day has a folder.
    copilot: Option<PathBuf>,
    /// See [`LEAVING`].
    marks: PathBuf,
    /// Locked while somebody finds out what goes, and while a session begins in one of these folders.
    leaving: Mutex<Leaving>,
}

/// What's being deleted at this moment.
#[derive(Default)]
pub struct Leaving {
    sessions: Vec<SessionId>,
    folders: Vec<PathBuf>,
}

impl Chats {
    pub fn new(sepulkit: &Path, copilot: Option<&Path>) -> Self {
        // Somebody may have moved them to another disk, with a link in their place. And before the first chat, there's
        // no such folder.
        let real = |parent: &Path| {
            let folder = parent.join(CHATS);
            let of_parent = || files::real_path(parent).map(|parent| parent.join(CHATS));
            let real = files::real_path(&folder).or_else(|_| of_parent());
            real.unwrap_or(folder)
        };
        Self {
            own: real(sepulkit),
            copilot: copilot.map(real),
            marks: sepulkit.join(LEAVING),
            leaving: Mutex::default(),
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

    /// Whether programs in this folder could change one of these.
    pub fn are_in(&self, folder: &Path) -> bool {
        let mut all = iter::once(&self.own).chain(&self.copilot);
        all.any(|all| is_in(all, folder) || is_in(folder, all))
    }

    /// Makes a new one. Its name says from when it is, to the second: nobody should get one with the name of another one
    /// that's gone, because a reminder may still be for that.
    pub fn create(&self, now: &str) -> io::Result<NewFolder> {
        fs::create_dir_all(&self.own)?;
        let mut number = 1;
        loop {
            let folder = self.own.join(match number {
                1 => now.to_owned(),
                _ => format!("{now}-{number}"),
            });
            match fs::create_dir(&folder) {
                Ok(()) => return Ok(NewFolder(Some(folder))),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// The one for the runs of this automation, whether it's there or not.
    pub fn of_automation(&self, id: &str) -> PathBuf {
        // The end of an ID is random, and a client can choose any text for one.
        let id = id_of(id).simple().to_string();
        self.own
            .join(format!("automation-{}", &id[id.len() - 12..]))
    }

    /// If this folder is made for chats or for an automation and isn't there any more, it comes back, empty.
    pub fn make_again(&self, folder: &Path) -> io::Result<()> {
        match self.own(folder).is_some_and(|own| own == folder) {
            true => fs::create_dir_all(folder),
            false => Ok(()),
        }
    }

    /// Those that Sepulkit has made for this session, or for the chat that it's from. If it works in one, that's the
    /// first.
    pub fn of(&self, info: &SessionInfo) -> Vec<PathBuf> {
        // Another program can also have worked in there. That's no reason to delete anything together with what
        // Sepulkit knows of it.
        let is_ours = !info.extra.contains_key(Source::KEY);
        let now = self.own(&info.folder).filter(|_| is_ours);
        let before = Marks::of(info).chat_folder;
        // Somebody may have moved Sepulkit's folder since then. Whatever is there now isn't from this chat.
        let before = before.filter(|it| self.own(it).as_ref() == Some(it));
        let mut all: Vec<PathBuf> = now.into_iter().chain(before).collect();
        all.dedup();
        all
    }

    /// Notes that an agent works in this folder from now on. `before` are the ones that its session [had](Self::of).
    pub fn mark(&self, marks: &mut Marks, folder: &Path, before: Vec<PathBuf>) {
        marks.project = self.find(folder).is_none().then(|| project_of(folder));
        let before = before.into_iter().find(|it| it.is_dir());
        marks.chat_folder = before.or_else(|| self.own(folder));
    }

    /// As long as the result is there, nobody deletes the folder of the chat that this one is in. Fails if somebody
    /// is just doing that.
    pub fn keep(&self, folder: &Path) -> Result<Option<MutexGuard<'_, Leaving>>, Fault> {
        let Some(own) = self.own(folder) else {
            return Ok(None);
        };
        let leaving = self.leaving();
        match leaving.folders.contains(&own) || !folder.is_dir() {
            true => Err(Fault::invalid(format!(
                "There's no folder {}.",
                folder.display()
            ))),
            false => Ok(Some(leaving)),
        }
    }

    fn mark_of(&self, folder: &Path) -> PathBuf {
        self.marks.join(folder.file_name().unwrap_or_default())
    }

    fn leaving(&self) -> MutexGuard<'_, Leaving> {
        self.leaving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where this automation works, unless it goes on in a session.
    fn folder_of(&self, it: &AutomationEntry) -> Option<PathBuf> {
        let mut folders = it.definition.session.working_directories.iter().flatten();
        if let Some(uri) = folders.next() {
            return files::path(uri);
        }
        let has_session = DefinitionExtra::of(&it.definition).session.is_some();
        let id = names::automation_id(&it.resource).filter(|_| !has_session);
        id.map(|id| self.of_automation(id))
    }
}

/// The folder so many levels below `parent` that this one is, or that it's in.
fn inside(parent: &Path, levels: usize, folder: &Path) -> Option<PathBuf> {
    // `..` leads somewhere else.
    if !is_in(folder, parent) || folder.components().any(|it| it == Component::ParentDir) {
        return None;
    }
    let below = folder.components().skip(parent.components().count());
    let below: Vec<Component> = below.take(levels).collect();
    (below.len() == levels).then(|| parent.components().chain(below).collect())
}

fn is_empty(folder: &Path) -> bool {
    fs::read_dir(folder).is_ok_and(|mut all| all.next().is_none())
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
        let now = jiff::Zoned::now().strftime("%Y-%m-%d-%H%M%S").to_string();
        let new = self.chats.create(&now);
        new.map_err(|error| Fault::internal(format!("Can't make a folder for this chat: {error}.")))
    }

    /// The folders of these sessions that nobody else needs. `gone` are all sessions that don't count any more, also
    /// these. Blocks.
    fn folders_only_of(&self, sessions: &[SessionId], gone: &[SessionId]) -> Vec<PathBuf> {
        // If nobody knows who has them, it's better to leave them there.
        let Ok(all) = self.store.list() else {
            return Vec::new();
        };
        let all = || all.iter().map(|it| &it.info);
        let these = all().filter(|it| sessions.contains(&it.id));
        let mut folders: Vec<PathBuf> = these.flat_map(|it| self.chats.of(it)).collect();
        folders.sort();
        folders.dedup();
        self.keep_free_ones(&mut folders, all().filter(|it| !gone.contains(&it.id)));
        folders
    }

    /// Leaves out those that one of these sessions or an automation needs.
    fn keep_free_ones<'a>(
        &self,
        folders: &mut Vec<PathBuf>,
        sessions: impl Iterator<Item = &'a SessionInfo>,
    ) {
        if folders.is_empty() {
            return;
        }
        // What another program has recorded is only to be read, until the user goes on with it in Sepulkit.
        let goes_on = |it: &&SessionInfo| {
            let source = Source::of(it);
            source.is_none_or(|source| has_gone_on(it, &source))
        };
        let of_session = |it: &SessionInfo| {
            let mut all = self.chats.of(it);
            all.push(it.folder.clone());
            all
        };
        let mut needed: Vec<PathBuf> = sessions.filter(goes_on).flat_map(of_session).collect();
        let automations = self.automations.shown.all();
        needed.extend(automations.iter().filter_map(|it| self.chats.folder_of(it)));
        folders.retain(|folder| {
            // If somebody has put a link in its place, what's there isn't from the chat.
            let is_real = || files::real_path(folder).is_ok_and(|real| real == *folder);
            !needed.iter().any(|it| is_in(it, folder)) && is_real()
        });
    }

    /// Whether what an agent has made would be left behind without this session, and nobody would know of it. Blocks.
    pub fn has_last_files(&self, session: SessionId) -> bool {
        let folders = self.folders_only_of(&[session], &[session]);
        folders.iter().any(|folder| !is_empty(folder))
    }

    /// Answers [`GOES_ALONG`](sepulkit_link::extension::GOES_ALONG). Blocks.
    pub fn what_goes_along(&self, sessions: &[SessionId]) -> Along {
        /// Nobody reads more of them in a question.
        const MOST: usize = 20;
        let mut found = Vec::new();
        let mut along = Along::default();
        for folder in self.folders_only_of(sessions, sessions) {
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

    /// The session is about to go. `agreed` are the folders that may go with everything in them. Blocks.
    pub fn take_leave(&self, session: SessionId, agreed: &[&PathBuf]) -> Leave<'_> {
        let mut leaving = self.chats.leaving();
        // If several go at once that have the same folder, the last one of them takes it along.
        leaving.sessions.push(session);
        let mut folders = self.folders_only_of(&[session], &leaving.sessions);
        folders.retain(|it| !leaving.folders.contains(it));
        let (empty, full): (Vec<_>, Vec<_>) = folders.into_iter().partition(|it| is_empty(it));
        let (full, others): (Vec<_>, Vec<_>) =
            full.into_iter().partition(|it| agreed.contains(&it));
        for folder in others {
            let folder = folder.display();
            tracing::info!(%session, %folder, "what's in the folder of a chat stays, because nobody was asked");
        }
        leaving.folders.extend(full.iter().chain(&empty).cloned());
        Leave {
            host: self,
            session: Some(session),
            full,
            empty,
        }
    }

    /// Deletes what the last host hasn't got to any more. Blocks.
    pub fn finish_leaves(&self) {
        let marks = fs::read_dir(&self.chats.marks);
        for mark in marks.into_iter().flatten().flatten() {
            let mut leaving = self.chats.leaving();
            let mut full = vec![self.chats.own.join(mark.file_name())];
            match self.store.list() {
                // Maybe the session is still there, because the host has died before it could delete that.
                Ok(all) => self.keep_free_ones(&mut full, all.iter().map(|it| &it.info)),
                Err(_) => return,
            }
            if full.is_empty() {
                let _ = fs::remove_file(mark.path());
            }
            leaving.folders.extend(full.iter().cloned());
            drop(leaving);
            let (host, session, empty) = (self, None, Vec::new());
            let leave = Leave {
                host,
                session,
                full,
                empty,
            };
            leave.end(true);
        }
    }

    /// Something has changed about this automation. If its folder is empty and nobody needs it, it goes. Blocks.
    pub fn tidy_up_after(&self, automation: &str) {
        let mut folder = vec![self.chats.of_automation(automation)];
        if !is_empty(&folder[0]) {
            return;
        }
        let _leaving = self.chats.leaving();
        if let Ok(all) = self.store.list() {
            self.keep_free_ones(&mut folder, all.iter().map(|it| &it.info));
            folder.iter().for_each(|it| _ = fs::remove_dir(it));
        }
    }
}

/// The folders that go together with a session. As long as this is there, nobody begins anything in them.
pub struct Leave<'a> {
    host: &'a Host,
    session: Option<SessionId>,
    /// With everything in them.
    full: Vec<PathBuf>,
    empty: Vec<PathBuf>,
}

impl Leave<'_> {
    pub fn folders(&self) -> impl Iterator<Item = &Path> {
        self.full.iter().chain(&self.empty).map(PathBuf::as_path)
    }

    /// If one of them can't go now, nothing of it has happened, and the error is for the user.
    pub fn prepare(&self) -> Result<(), Fault> {
        for folder in &self.full {
            look_for_obstacle(folder)
                .map_err(|found| Fault::internal(in_the_way(folder, &found)))?;
        }
        let chats = &self.host.chats;
        for folder in &self.full {
            let marked = fs::create_dir_all(&chats.marks);
            // Without this, it goes all the same. People also delete things because the disk is full.
            let _ = marked.and_then(|()| fs::write(chats.mark_of(folder), ""));
        }
        Ok(())
    }

    /// Deletes them if the session is gone. Otherwise, everything is as it was.
    pub fn end(self, is_gone: bool) {
        for folder in &self.full {
            let gone = match is_gone {
                true => remove_folder(folder),
                false => Ok(()),
            };
            match gone {
                Ok(()) => drop(fs::remove_file(self.host.chats.mark_of(folder))),
                Err(error) => {
                    let folder = folder.display();
                    tracing::error!(%folder, %error, "couldn't delete the folder of a chat, so the next host tries it");
                }
            }
        }
        if is_gone {
            // There may be something in there by now. Then it stays.
            self.empty.iter().for_each(|it| _ = fs::remove_dir(it));
        }
    }
}

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        let mut leaving = self.host.chats.leaving();
        leaving.sessions.retain(|it| Some(*it) != self.session);
        leaving
            .folders
            .retain(|it| !self.folders().any(|gone| gone == it));
    }
}

fn in_the_way(folder: &Path, Obstacle { path, problem }: &Obstacle) -> String {
    let inside = path.strip_prefix(folder).ok();
    let inside = inside.filter(|it| !it.as_os_str().is_empty());
    let what = inside.map_or_else(
        || "its folder".to_owned(),
        |it| format!("“{}” in its folder", it.display()),
    );
    // On Windows, that's what these mean.
    let is_open = cfg!(windows) && matches!(problem.raw_os_error(), Some(32 | 33));
    match is_open {
        true => format!(
            "Another program is using {what}, so nothing was deleted. Close it there, and try again."
        ),
        false => format!("Sepulkit can't delete {what}, so nothing was deleted: {problem}."),
    }
}

#[cfg(test)]
mod tests {
    use sepulkit_core::{agent::Status, time::Timestamp};
    use sepulkit_link::extension::{SessionExtra, from_meta};
    use sepulkit_store::Listed;
    use serde_json::{Value, json};

    use super::*;
    use crate::session::summary;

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
        // Programs that are at work there could change one.
        for folder in [&root, &own, &copilot.join("2026-12-31")] {
            assert!(chats.are_in(folder), "{folder:?}");
        }
        assert!(!chats.are_in(&root.join("sessions")));
        let outside = own.join("../sessions");
        for folder in [root, own, copilot.join("2026-12-31"), copilot, outside] {
            assert_eq!(chats.find(&folder), None, "{folder:?}");
        }
        let shouted = first.to_string_lossy().replace("chats", "CHATS");
        let same = cfg!(any(windows, target_os = "macos"));
        assert_eq!(chats.own(Path::new(&shouted)), same.then_some(first));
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

    /// Whatever has been saved with a session, clients hear of each folder that could go with it.
    #[test]
    fn only_its_folder_says_whether_a_session_is_a_chat() {
        let root = tempfile::tempdir().unwrap();
        let root = files::real_path(root.path()).unwrap();
        let chats = Chats::new(&root, None);
        let (own, project) = (root.join("chats/2027-01-02"), root.join("shop"));
        let look = |folder: &Path, extra: Value| {
            let info = SessionInfo {
                id: SessionId::new(),
                title: String::new(),
                folder: folder.to_owned(),
                created: Timestamp(0),
                changed: Timestamp(0),
                status: Status::Idle,
                grants: Vec::new(),
                extra: serde_json::from_value(extra).unwrap(),
            };
            let damaged = None;
            let summary = summary::listed(&chats, &Listed { info, damaged });
            let extra: SessionExtra = from_meta(summary.meta.as_ref()).unwrap_or_default();
            assert_eq!(extra.is_chat, summary.project.is_none());
            (extra.is_chat, extra.chat_folder)
        };
        let uri = Some(files::uri(&own));
        assert_eq!(look(&own, json!({})), (true, uri.clone()));
        // A version without chats has saved it.
        let old = json!({ "host": { "project": { "folder": own, "name": "2027-01-02" } } });
        assert_eq!(look(&own, old), (true, uri.clone()));
        let moved = |from: &Path| json!({ "host": { "chat_folder": from } });
        assert_eq!(look(&project, moved(&own)), (false, uri));
        // Somebody has moved Sepulkit since then, so that one may be from another chat.
        let before = root.join("before/chats/2027-01-02");
        assert_eq!(look(&project, moved(&before)), (false, None));
        // Another program has worked in there. Sepulkit only knows that.
        assert_eq!(look(&own, json!({ "import": {} })), (true, None));
    }

    /// Any text can be the ID of one.
    #[test]
    fn each_automation_has_a_folder_of_its_own() {
        let root = tempfile::tempdir().unwrap();
        let chats = Chats::new(root.path(), None);
        let id = "0198c2de-0000-7000-8000-00000000abcd";
        let folder = chats.of_automation(id);
        assert!(folder.ends_with("automation-00000000abcd"), "{folder:?}");
        let other = chats.of_automation("../../x");
        assert_eq!(chats.own(&other), Some(other.clone()));
        assert_ne!(other, folder);
        assert!(!folder.exists());
        chats.make_again(&folder).unwrap();
        assert!(folder.exists());
        let elsewhere = root.path().join("project");
        chats.make_again(&elsewhere).unwrap();
        assert!(!elsewhere.exists());
    }
}
