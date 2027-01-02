//! The commands of a session whose folder the user doesn't trust. All of them are in one lock.

use std::{io, path::PathBuf};

use super::Interpreter;
use crate::{
    paths,
    process::{Lock, NoLock, Stop},
    stranger::{self, Stranger, powershell},
};

#[cfg(test)]
mod tests;

/// Where Sepulkit keeps what's only for strangers.
pub struct Folders {
    /// Each project has one in there.
    pub projects: PathBuf,
    pub powershell: PathBuf,
}

/// What a lock is for.
pub struct Wanted<'a> {
    /// The folder that isn't trusted, without links.
    pub project: PathBuf,
    /// Other folders that commands may read.
    pub more: &'a [PathBuf],
    pub internet: bool,
}

/// Returns a shell that runs its commands in a lock. The first time, that can take as long as a download. Then `say`
/// gets something for the user.
pub fn lock_in(
    usual: &Interpreter,
    folders: &Folders,
    wanted: &Wanted,
    stop: &Stop,
    say: &mut dyn FnMut(&str),
) -> Result<Interpreter, NoLock> {
    // Nothing should be downloaded for a lock that can't be made.
    if !Lock::is_known() {
        return Err(NoLock::Unknown);
    }
    let own = stranger::own_folder(&folders.projects, &wanted.project);
    let mut stranger = Stranger::new(&wanted.project, &own, wanted.more, usual.variables())?;
    let program = match usual.program_for_lock(&folders.powershell) {
        Some(program) => program,
        None => {
            say(&powershell::news());
            let program = powershell::download(&folders.powershell, stop);
            program.map_err(|problem| NoLock::Refused(io::Error::other(problem)))?
        }
    };
    let program = paths::real(&program).map_err(NoLock::Refused)?;
    stranger.add_shell(&program);
    let lock = Lock::new(&stranger.rights(wanted.internet))?;
    Ok(usual.in_lock(program, &stranger, lock))
}
