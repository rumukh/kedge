//! What a [`Lock`](super::Lock) allows, and why there may be none.

use std::{error::Error, fmt, io, path::PathBuf};

/// What programs in a lock get, and everything that they start. The system refuses all the rest: other files, other
/// programs and what they keep, the settings of the user, the clipboard, and servers on this computer and near it.
///
/// A folder stands for all that's in it, too, and a drive for everything on it. If one is in another one, the closer one
/// counts. All of them have to be whole paths without links on this computer. They needn't be there yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    /// They may do everything there.
    pub change: Vec<PathBuf>,
    pub read: Vec<PathBuf>,
    /// They see which names there are, but can't open anything. PowerShell and Java can't work in a folder without the
    /// names in all folders above it.
    pub names: Vec<PathBuf>,
    /// They can't open anything there, even if somebody has opened it for all programs in containers. Then the names
    /// above it don't help either.
    pub deny: Vec<PathBuf>,
    /// The internet, but no computer nearby.
    pub internet: bool,
}

/// Why programs can't be locked in. Whoever wants a lock then has to do without the program.
#[derive(Debug)]
pub enum NoLock {
    /// This system can't do that.
    Unknown,
    /// We've made so many that there may soon be none left for other programs.
    TooMany,
    /// The system doesn't want this one.
    Refused(io::Error),
}

impl fmt::Display for NoLock {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("this system can't lock programs in"),
            Self::TooMany => f.write_str("there were too many locks since the last start"),
            Self::Refused(problem) => write!(f, "the system refuses the lock: {problem}"),
        }
    }
}

impl Error for NoLock {}
