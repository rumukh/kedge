//! The commands of sessions whose folders the user doesn't trust. All of a session are in one lock.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use sepulkit_core::{id::SessionId, tool::Workplace};

use super::Interpreter;
use crate::{
    paths,
    process::{Lock, NoLock, Stop},
    stranger::{self, Stranger, powershell},
    trust::{CurrentSettings, ForStrangers},
};

#[cfg(test)]
mod tests;

/// How long a lock stays that nobody uses. Whatever still runs in there stays locked in.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// How long nobody tries again where there couldn't be one. Maybe a download has failed.
const WAIT: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
pub struct Locks {
    /// `None` if nobody wants any.
    folders: Option<ForStrangers>,
    own_settings: Arc<CurrentSettings>,
    all: Mutex<HashMap<SessionId, Locked>>,
    /// Where there couldn't be one, and since when.
    failed: Mutex<HashMap<PathBuf, Instant>>,
    /// Whether it's as if this Windows could do it. But nobody makes a real one then.
    #[cfg(test)]
    acts_known: bool,
}

struct Locked {
    shell: Arc<Interpreter>,
    wanted: Wanted,
    used: Instant,
}

impl Locks {
    pub fn new(folders: Option<ForStrangers>, own_settings: Arc<CurrentSettings>) -> Self {
        Self {
            folders,
            own_settings,
            ..Self::default()
        }
    }

    /// Whether that happens at all. If not, everything is as if there were no locks.
    pub fn are_on(&self) -> bool {
        let is_known = Lock::is_known();
        #[cfg(test)]
        let is_known = is_known || self.acts_known;
        self.folders.as_ref().is_some_and(|it| it.are_wanted) && is_known
    }

    /// Whether commands in this folder can be locked in, as far as anybody can tell before trying it.
    pub fn can(&self, folder: &Path) -> bool {
        self.place_for(folder).is_some()
    }

    /// Where commands have their temporary files. `None` if they aren't locked in there.
    pub fn temporary(&self, place: &Workplace) -> Option<PathBuf> {
        let is_locked = !place.trusted && place.locks;
        is_locked.then(|| self.temporary_in(&place.folder))?
    }

    /// The same for a folder in which all commands have to be locked in.
    pub fn temporary_in(&self, folder: &Path) -> Option<PathBuf> {
        let (folders, project) = self.place_for(folder)?;
        let failed = lock(&self.failed).get(&project).copied();
        let is_fine = failed.is_none_or(|since| since.elapsed() > WAIT);
        is_fine.then(|| stranger::temporary(&folders.projects, &project))
    }

    fn place_for(&self, folder: &Path) -> Option<(&ForStrangers, PathBuf)> {
        let folders = self.folders.as_ref().filter(|_| self.are_on())?;
        let project = stranger::on_a_drive(folder)?;
        // They could change everything that's in it.
        let is_fine = !self.own_settings.get().are_in(&project);
        is_fine.then_some((folders, project))
    }

    /// Returns a shell that runs its commands in the lock of this session, and whether it's another one than before.
    /// They may also read `more`. The first time, this can take as long as a download. Then `say` gets something for
    /// the user.
    pub(super) fn shell_for(
        &self,
        usual: &Interpreter,
        place: &Workplace,
        more: &[PathBuf],
        stop: &Stop,
        say: &mut dyn FnMut(&str),
    ) -> Result<(Arc<Interpreter>, bool), String> {
        let no_lock = |problem: NoLock| {
            format!(
                "Commands can't be locked in here, because {problem}. So this one hasn't run. Call it again, then the \
                 user is asked."
            )
        };
        let Some((folders, project)) = self.place_for(&place.folder) else {
            return Err(no_lock(NoLock::Unknown));
        };
        let wanted = Wanted {
            project,
            is_from_trusted: place.is_from_trusted,
            internet: place.internet,
        };
        if let Some(known) = lock(&self.all).get_mut(&place.session)
            && known.wanted == wanted
            && known.shell.holds()
        {
            known.used = Instant::now();
            return Ok((known.shell.clone(), false));
        }
        let mut make = || {
            #[cfg(test)]
            if self.acts_known {
                return Err(NoLock::Refused(io::Error::other("made up")));
            }
            paths::git::strangers_are_in(&wanted.project);
            lock_in(usual, folders, &wanted, more, stop, say)
        };
        let shell = make().map_err(|problem| {
            // Unless the user didn't want to wait for it.
            if !matches!(&problem, NoLock::Refused(it) if it.kind() == io::ErrorKind::Interrupted) {
                lock(&self.failed).insert(wanted.project.clone(), Instant::now());
            }
            no_lock(problem)
        })?;
        let shell = Arc::new(shell);
        let locked = Locked {
            shell: shell.clone(),
            wanted,
            used: Instant::now(),
        };
        // The PowerShells that wait in the last one end now.
        lock(&self.all).insert(place.session, locked);
        Ok((shell, true))
    }

    /// Forgets locks that nobody uses any more, and deletes the caches of projects that nobody works on. It can take
    /// long.
    pub fn clean(&self) {
        let Some(folders) = &self.folders else {
            return;
        };
        let mut all = lock(&self.all);
        all.retain(|_, it| it.used.elapsed() < KEEP);
        let used = all
            .values()
            .map(|it| stranger::own_folder(&folders.projects, &it.wanted.project));
        let used: Vec<_> = used.collect();
        drop(all);
        let is_used = |folder: &Path| used.iter().any(|it| it == folder);
        stranger::clean(&folders.projects, SystemTime::now(), is_used);
    }
}

fn lock<T>(all: &Mutex<T>) -> MutexGuard<'_, T> {
    all.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a lock is for. Nobody can change that later.
#[derive(PartialEq, Eq)]
struct Wanted {
    /// The folder that isn't trusted, without links.
    project: PathBuf,
    /// See [`Workplace::is_from_trusted`].
    is_from_trusted: bool,
    internet: bool,
}

fn lock_in(
    usual: &Interpreter,
    folders: &ForStrangers,
    wanted: &Wanted,
    more: &[PathBuf],
    stop: &Stop,
    say: &mut dyn FnMut(&str),
) -> Result<Interpreter, NoLock> {
    let Wanted {
        project,
        is_from_trusted,
        internet,
    } = wanted;
    let own = stranger::own_folder(&folders.projects, project);
    let mut stranger = Stranger::new(project, *is_from_trusted, &own, more, usual.variables())?;
    let program = match usual.program_for_lock(&folders.powershell) {
        Some(program) => program,
        None => {
            say(&powershell::news());
            powershell::download(&folders.powershell, stop).map_err(NoLock::Refused)?
        }
    };
    let program = paths::real(&program).map_err(NoLock::Refused)?;
    stranger.add_shell(&program);
    let lock = Lock::new(&stranger.rights(*internet))?;
    Ok(usual.in_lock(program, &stranger, lock))
}
