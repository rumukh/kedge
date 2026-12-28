//! What may be deleted or replaced without asking, depending on where it is.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
};

use super::{Asks, Found, Kind, Situation, UNKNOWN, files::is_everything};
use crate::trust;

/// How many characters all the paths may have that are looked at. Looking at the disk takes longer
/// than everything else here, above all if a path is long and doesn't exist.
const LOOKS: usize = 200_000;
/// A look costs at least as much as this many characters.
const LOOK: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Harm {
    Deletes,
    /// The content of a file.
    Replaces,
    /// The permissions of everything in a folder.
    Opens,
    /// What isn't committed in a repository.
    Resets,
}

/// How much is meant.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Extent {
    /// What's at the path.
    Itself,
    /// Everything in the folder.
    Content,
    /// Something in the folder. What it is isn't known.
    Something,
}

enum Spot {
    /// It isn't a file, or nobody can tell what it is.
    Nothing,
    Here(PathBuf, Extent),
    /// On another computer, or in another system on this one.
    Elsewhere(String, Extent),
    /// A disk, or a part of the registry.
    System,
}

pub struct Places<'a> {
    situation: &'a Situation<'a>,
    /// The real names of the folders for temporary files.
    temporary: OnceCell<Vec<PathBuf>>,
    seen: RefCell<HashMap<PathBuf, Found>>,
    left: Cell<usize>,
}

impl<'a> Places<'a> {
    pub fn new(situation: &'a Situation<'a>) -> Self {
        Self {
            situation,
            temporary: OnceCell::new(),
            seen: RefCell::default(),
            left: Cell::new(LOOKS),
        }
    }

    pub fn look(&self, path: &Path) -> Found {
        if let Some(found) = self.seen.borrow().get(path) {
            return found.clone();
        }
        let cost = LOOK + path.as_os_str().len();
        self.left.set(self.left.get().saturating_sub(cost));
        let found = if self.are_enough() {
            Found {
                path: path.into(),
                kind: Kind::Nothing,
                is_recent: false,
            }
        } else {
            (self.situation.look)(path)
        };
        self.seen.borrow_mut().insert(path.into(), found.clone());
        found
    }

    /// Whether it would take too long to look at more of them.
    pub fn are_enough(&self) -> bool {
        self.left.get() == 0
    }

    /// Whether a program may do this to a path, which has to be absolute and have slashes.
    pub fn judge(&self, harm: Harm, program: &str, path: &str, is_remote: bool) -> Asks {
        let place = match self.locate(path, is_remote) {
            Spot::Nothing => return Ok(()),
            Spot::System => "",
            Spot::Elsewhere(folder, extent) => {
                let is_temporary = ["/tmp", "/var/tmp"].iter().any(|temporary| {
                    let inside = folder.strip_prefix(temporary);
                    inside.is_some_and(|inside| {
                        inside.starts_with('/') || inside.is_empty() && extent == Extent::Something
                    })
                });
                // Whether there's something to replace can't be seen from here.
                if is_temporary || matches!(harm, Harm::Replaces | Harm::Resets) {
                    return Ok(());
                }
                if is_remote {
                    " on another computer"
                } else {
                    ", which is outside the project"
                }
            }
            Spot::Here(path, extent) => match self.judge_here(harm, &path, extent)? {
                Some(place) => place,
                None => return Ok(()),
            },
        };
        let does = match harm {
            Harm::Deletes => "deletes",
            Harm::Replaces => "replaces",
            Harm::Opens => "changes the permissions of everything in",
            Harm::Resets => "throws away changes in",
        };
        let mut path = path.replace(UNKNOWN, "…");
        if cfg!(windows) && !path.starts_with('/') {
            path = path.replace('/', "\\");
        }
        let (program, path) = (trust::quote(program), trust::quote(&path));
        Err(format!("{program} {does} {path}{place}."))
    }

    /// Whether a file may be changed or replaced without asking.
    pub fn may_change(&self, file: &Path) -> bool {
        self.judge_here(Harm::Replaces, file, Extent::Itself) == Ok(None)
    }

    /// Returns what's special about a place, or `None` if nobody has to be asked.
    fn judge_here(
        &self,
        harm: Harm,
        path: &Path,
        extent: Extent,
    ) -> Result<Option<&'static str>, String> {
        let mut found = self.look(path);
        if harm == Harm::Deletes
            && extent == Extent::Itself
            && let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        {
            // Deleting a link doesn't touch what it leads to.
            found.path = self.look(parent).path.join(name);
        }
        let path = &*found.path;
        let own = self.situation.own_settings;
        if own.contain(path) {
            return Err(trust::OWN.into());
        }
        // What isn't there can't get lost, and a folder isn't replaced by a file. Agents often
        // write helpers outside of the project, and it would be tiresome to be asked each time
        // that one of them changes.
        let is_replaced = found.kind == Kind::File && extent == Extent::Itself && !found.is_recent;
        if found.kind == Kind::Nothing || harm == Harm::Replaces && !is_replaced {
            return Ok(None);
        }
        let project = self.situation.project;
        // An agent may do there what it wants, too. Otherwise it would have to ask before it can clean
        // up after itself.
        let scratch = self.situation.scratch;
        let is_scratch = scratch.is_some_and(|scratch| path.starts_with(scratch));
        if is_scratch || path.starts_with(project) {
            if harm != Harm::Deletes || extent == Extent::Something {
                return Ok(None);
            }
            if own.are_in(path) {
                return Err(trust::OWN.into());
            }
            return Ok(if project.starts_with(path) {
                Some(", which is the whole project")
            } else if path == project.join(".git") {
                Some(", and with it the project's history")
            } else {
                None
            });
        }
        let has_project = extent != Extent::Something && project.starts_with(path);
        if !has_project && self.is_temporary(path, extent) {
            return Ok(None);
        }
        Ok(Some(", which is outside the project"))
    }

    /// Whether it's in a folder for temporary files. All of such a folder is a different matter:
    /// other programs use it, too.
    fn is_temporary(&self, path: &Path, extent: Extent) -> bool {
        let folders = self.temporary.get_or_init(|| {
            let variable = self.situation.variable;
            let named = ["TMPDIR", "TEMP", "TMP"]
                .iter()
                .filter_map(|name| variable(name));
            let local = variable("LOCALAPPDATA").map(|folder| format!("{folder}\\Temp"));
            let usual = ["/tmp", "/var/tmp"].iter().filter(|_| cfg!(unix));
            named
                .chain(local)
                .chain(usual.map(ToString::to_string))
                .map(|folder| self.look(Path::new(&folder)).path)
                .collect()
        });
        folders.iter().any(|folder| {
            path.starts_with(folder) && (path != folder || extent == Extent::Something)
        })
    }

    fn locate(&self, path: &str, is_remote: bool) -> Spot {
        // An address, but not `C://folder`.
        let is_address = path
            .split_once("://")
            .is_some_and(|(kind, _)| kind.len() > 1 && !kind.contains('/'));
        if path.is_empty() || path.starts_with(UNKNOWN) || is_address {
            return Spot::Nothing;
        }
        if let Some(device) = path.strip_prefix("/dev/") {
            let name = device.split('/').next().unwrap_or_default();
            let is_harmless = name.starts_with("tty")
                || [
                    "null", "stdout", "stderr", "stdin", "fd", "zero", "full", "random", "urandom",
                    "shm", "pts", "mqueue", "tcp", "udp",
                ]
                .contains(&name);
            return if is_harmless {
                Spot::Nothing
            } else {
                Spot::System
            };
        }
        if path.starts_with("//./") {
            return Spot::System;
        }
        let lower = path.to_lowercase();
        if ["nul", "con"].contains(&lower.rsplit('/').next().unwrap_or_default()) {
            return Spot::Nothing;
        }
        if let Some((drive, _)) = lower.split_once(':')
            && drive.len() > 1
            && !drive.starts_with('/')
        {
            // Other things that PowerShell shows as drives.
            let registry = ["hklm", "hkcu", "hkcr", "hku", "hkcc", "cert"];
            return if registry.contains(&drive) || drive.ends_with("registry") {
                Spot::System
            } else {
                Spot::Nothing
            };
        }

        let (folder, extent) = match path.find([UNKNOWN, '*', '?', '[', '{']) {
            None => (path, Extent::Itself),
            Some(at) => {
                let start = path[..at].rfind('/').map_or(0, |slash| slash + 1);
                let (folder, rest) = path.split_at(start);
                let extent = if rest
                    .split('/')
                    .all(|part| part.is_empty() || is_everything(part))
                {
                    Extent::Content
                } else {
                    Extent::Something
                };
                (folder, extent)
            }
        };
        let has_drive = folder.chars().nth(1) == Some(':');
        // Without the slash at the end, except for the root.
        let short = folder.trim_end_matches('/');
        let folder = if short.is_empty() || has_drive && short.len() == 2 {
            folder
        } else {
            short
        };
        // Looking at other computers could take long.
        let is_share = folder.starts_with("//");
        let project = self.situation.project.to_string_lossy();
        let is_here = !is_remote
            && if is_share {
                project.starts_with(r"\\")
            } else {
                has_drive == cfg!(windows)
            };
        if is_here {
            Spot::Here(folder.into(), extent)
        } else {
            Spot::Elsewhere(folder.into(), extent)
        }
    }
}
