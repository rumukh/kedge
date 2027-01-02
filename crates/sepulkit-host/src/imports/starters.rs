//! Which of our agents has started a session of the Copilot CLI.
//!
//! The CLI doesn't say that. But while it runs, its process has the variables of the command that it was started by.
//! So as long as commands are running, this looks for new sessions, and asks the system about the process that has
//! each of them open. Either that's certain, or nobody knows it: a wrong answer would be worse than none.
//!
//! Later, only the folder can tell. In the scratch folder of a session, nobody works but its agent, and whoever that
//! has started.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use sepulkit_core::id::SessionId;
use sepulkit_import::{AGENT_SESSION, Beginnings, Begun, Client, Found, List, Source, Starter};
use sepulkit_link::CALL_MARK;
use sepulkit_store::Listed;
use sepulkit_tools::Origin;
use tokio::{task::spawn_blocking, time::sleep};
use uuid::Uuid;

use super::{Imports, LOOK_EVERY};
use crate::{
    catalogue,
    host::Host,
    session::{Job, summary::Marks},
};

/// How often to look while a command is running. Even for the shortest answer, the CLI needs several seconds.
const LOOK: Duration = Duration::from_secs(1);

/// Notices it for as long as the host is there.
pub async fn watch(host: Arc<Host>) {
    let mut last = Beginnings::default();
    while host.imports.importer.is_some() {
        host.ongoing.until_one_runs().await;
        sleep(LOOK).await;
        let looking = host.clone();
        let look = move || {
            let has_begun = looking.imports.look_for_starts(&looking, &mut last);
            (last, has_begun)
        };
        let (known, has_begun) = spawn_blocking(look).await.unwrap_or_default();
        last = known;
        if has_begun {
            // There's nothing in it yet, so nobody could list it now.
            let host = host.clone();
            tokio::spawn(async move {
                sleep(LOOK_EVERY).await;
                host.imports.look_again();
            });
        }
    }
}

impl Imports {
    /// Whether a command of an agent has started the CLI since the last time. Blocks.
    fn look_for_starts(&self, host: &Host, last: &mut Beginnings) -> bool {
        let Some(importer) = &self.importer else {
            return false;
        };
        let mut has_begun = false;
        for begun in importer.begun(last) {
            if let Some(starter) = starter_of(host, &begun, last) {
                let (session, by) = (&begun.name, starter.session);
                tracing::info!(session, %by, "an agent has started the Copilot CLI");
                self.starters.note(&begun.name, starter);
                has_begun = true;
            }
        }
        has_begun
    }

    /// For sessions of the CLI that nobody has seen when they began, for example because an earlier version of
    /// Sepulkit was running. `own` is what's in the store.
    pub(super) fn look_at_folders(&self, host: &Host, list: &mut List, own: &[Listed]) {
        let scratch = Scratch::of(host);
        for found in &mut list.sessions {
            if found.client != Client::Cli || found.started_by.is_some() {
                continue;
            }
            found.started_by = scratch.owner_of(found, own).map(|owner| {
                let starter = session_of_ours(host, owner);
                self.starters.note(&found.name, starter.clone());
                starter
            });
        }
    }

    /// Tells clients for which sessions something else is known now about who has started them. Those that aren't in
    /// the store have only what a look has found, and [`compare`](Self::compare) tells about that. Blocks.
    pub(super) fn tell_starters(&self, host: &Host) {
        let news = self.starters.take_news();
        if news.is_empty() {
            return;
        }
        for listed in host.store.list().unwrap_or_default() {
            let source = Source::of(&listed.info);
            // One that's open says it itself.
            if source.is_some_and(|source| news.contains(&source.name))
                && !host.sessions.tell(listed.info.id, Job::StarterChanged)
            {
                catalogue::tell_closed(host, &listed);
            }
        }
    }
}

/// `None` if it was the user, if it was another program, or if nobody can tell.
fn starter_of(host: &Host, begun: &Begun, last: &Beginnings) -> Option<Starter> {
    let mut origins = begun.processes().filter_map(|process| {
        let origin = Origin::of(process)?;
        begun.is_by(process, origin.begun).then_some(origin)
    });
    let origin = origins.next()?;
    let session = host.ongoing.session_of(origin.variable(CALL_MARK)?)?;
    match origin.variable(AGENT_SESSION) {
        // Ours has started an agent of Copilot, and that one has started this session.
        Some(nearest) if nearest != begun.name => last.starter(nearest),
        _ => Some(session_of_ours(host, session)),
    }
}

fn session_of_ours(host: &Host, session: SessionId) -> Starter {
    let info = host.store.read(session).and_then(|reader| reader.info());
    let info = info.ok();
    Starter {
        session,
        name: info.as_ref().and_then(|info| Marks::of(info).name),
        // By now, it may have been deleted.
        title: info.map(|info| info.title).unwrap_or_default(),
    }
}

/// The folder with the scratch folders of all sessions, as somebody may have written it.
struct Scratch(Vec<PathBuf>);

impl Scratch {
    fn of(host: &Host) -> Self {
        let any = host.store.scratch_path(SessionId::new());
        let all = any.parent().map(Into::into);
        let real = all.as_deref().and_then(|it| sepulkit_paths::real(it).ok());
        Self(all.into_iter().chain(real).collect())
    }

    /// Whose scratch folder it has worked in. `None` if another session of ours works there as well, because it
    /// could also be that one.
    fn owner_of(&self, found: &Found, own: &[Listed]) -> Option<SessionId> {
        let owner = self.session_in(&found.folder)?;
        let works_there = |it: &&Listed| {
            it.info.id != owner
                && self.session_in(&it.info.folder) == Some(owner)
                && Source::of(&it.info).is_none()
        };
        own.iter().find(works_there).is_none().then_some(owner)
    }

    fn session_in(&self, folder: &Path) -> Option<SessionId> {
        let mut places = self.0.iter();
        let scratch = places.find(|place| sepulkit_paths::is_in(folder, place))?;
        let name = folder.components().nth(scratch.components().count())?;
        let id = Uuid::try_parse(name.as_os_str().to_str()?).ok()?;
        Some(SessionId(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_folder_says_whose_it_is() {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        let root = PathBuf::from(root).join("Sepulkit");
        let scratch = Scratch(vec![root.join("other"), root.join("scratch")]);
        let id = SessionId::new();
        let own = root.join("scratch").join(id.to_string());
        let other = root.join("other").join(id.to_string());
        for folder in [own.clone(), own.join("a/b"), other] {
            assert_eq!(
                scratch.session_in(&folder),
                Some(id),
                "{}",
                folder.display()
            );
        }
        for folder in [
            root.join("scratch"),
            root.join("scratch/work"),
            root.join(id.to_string()),
            root.join("scratch 2").join(id.to_string()),
            PathBuf::new(),
        ] {
            assert_eq!(scratch.session_in(&folder), None, "{}", folder.display());
        }
    }
}
