//! What may be deleted or replaced without asking, depending on where it is.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeSet, HashMap},
    path::{Component, Path, PathBuf},
};

use sepulkit_saved::pattern;

use super::{
    Asks, Found, Kind, SOME, Situation, UNKNOWN, files::is_everything, losses::Losses,
    walk::without_parents,
};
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
    /// The same, but the old one is still there with another name.
    Changes,
    /// The same, but if a link is there, only that gets another target.
    Links,
    /// Takes something to where temporary files are, so it could be gone soon.
    Discards,
    /// The permissions of everything in a folder.
    Opens,
    /// What isn't committed in a repository.
    Resets,
    /// What git doesn't know in a repository.
    Cleans,
    /// Something in the repository itself.
    Forgets,
    /// The same as [`Self::Resets`], but nobody has to agree to that. The same goes for the next ones.
    Touches,
    /// Git puts other files there, but refuses that for all that it doesn't have, unless it should ignore them.
    Switches,
    /// It goes. But whoever does that refuses if anybody could miss it, or nobody can tell whether it's a file.
    Takes,
    /// It only goes to another place.
    Moves,
}

/// How much is meant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    /// What's at the path.
    Itself,
    /// Everything in the folder.
    Content,
    /// Some of what's in the folder, such as `*.txt`. It isn't known which.
    Some { may_be_git: bool },
    /// Something in the folder with a name that isn't known. It may not even be there.
    Unclear,
}

impl Extent {
    fn is_partial(self) -> bool {
        matches!(self, Self::Some { .. } | Self::Unclear)
    }
}

/// Without these, everything that a repository has ever had is gone.
const HISTORY: [&str; 4] = ["objects", "refs", "logs", "packed-refs"];

pub enum Spot {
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
    /// Whether the project is all that the user has. Somebody may trust that, but it isn't a project in
    /// which an agent can do what it wants.
    is_home: bool,
    /// The real names of the folders for temporary files.
    temporary: OnceCell<Vec<PathBuf>>,
    seen: RefCell<HashMap<PathBuf, Found>>,
    left: Cell<usize>,
    pub losses: RefCell<Losses>,
    /// The reasons that are about something in the project.
    pub inside: RefCell<BTreeSet<String>>,
}

impl<'a> Places<'a> {
    pub fn new(situation: &'a Situation<'a>) -> Self {
        Self {
            situation,
            is_home: situation.start.has_home_in(situation.project),
            temporary: OnceCell::new(),
            seen: RefCell::default(),
            left: Cell::new(LOOKS),
            losses: RefCell::default(),
            inside: RefCell::default(),
        }
    }

    /// The same as [`Self::look`] for something that no question depends on.
    pub fn look_once(&self, path: &Path) -> Found {
        (self.situation.look)(path)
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
                is_link: false,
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
        let spot = self.locate(path, is_remote);
        if let Spot::Here(at, extent) = &spot {
            self.loses(harm, program, path, at, *extent);
        }
        let harm = match harm {
            Harm::Touches | Harm::Switches | Harm::Takes | Harm::Moves => return Ok(()),
            Harm::Cleans => Harm::Deletes,
            Harm::Forgets => Harm::Resets,
            harm => harm,
        };
        let mut is_inside = false;
        let place = match spot {
            Spot::Nothing => return Ok(()),
            Spot::System => "",
            Spot::Elsewhere(folder, extent) => {
                let is_temporary = is_temporary_elsewhere(&folder, extent);
                // Whether there's something to replace can't be seen from here.
                let is_here = matches!(harm, Harm::Deletes | Harm::Discards | Harm::Opens);
                if is_temporary || !is_here {
                    return Ok(());
                }
                if is_remote {
                    " on another computer"
                } else {
                    ", which is outside the project"
                }
            }
            Spot::Here(path, extent) => match self.judge_here(harm, &path, extent)? {
                Some(place) => {
                    is_inside = self.look(&path).path.starts_with(self.situation.project);
                    place
                }
                None => return Ok(()),
            },
        };
        let does = match harm {
            Harm::Deletes => "deletes",
            Harm::Replaces | Harm::Links | Harm::Changes => "replaces",
            Harm::Discards => "moves",
            Harm::Opens => "changes the permissions of everything in",
            _ => "throws away changes in",
        };
        let mut path = path.replace(SOME, "…").replace(UNKNOWN, "…");
        if cfg!(windows) && !path.starts_with('/') {
            path = path.replace('/', "\\");
        }
        let (program, path) = (trust::quote(program), trust::quote(&path));
        let end = match harm {
            Harm::Discards => ", to a folder for temporary files",
            _ => "",
        };
        let reason = format!("{program} {does} {path}{place}{end}.");
        if is_inside {
            self.inside.borrow_mut().insert(reason.clone());
        }
        Err(reason)
    }

    /// The path if it's a file or a folder on this computer, and only that one.
    pub fn place_here(&self, path: &str) -> Option<PathBuf> {
        match self.locate(path, false) {
            Spot::Here(path, Extent::Itself) => Some(path),
            _ => None,
        }
    }

    pub fn is_scratch(&self, path: &Path) -> bool {
        let scratch = self.situation.scratch;
        scratch.is_some_and(|scratch| path.starts_with(scratch))
    }

    /// Whether it's on another computer, and the project isn't.
    pub fn is_away(&self, path: &Path) -> bool {
        let is_share = |path: &Path| path.to_string_lossy().starts_with(r"\\");
        is_share(path) && !is_share(self.situation.project)
    }

    /// Whether something that's moved there is with the temporary files then.
    pub fn are_temporary_in(&self, folder: &str) -> bool {
        match self.locate(folder, false) {
            Spot::Here(folder, _) => {
                let folder = self.look(&folder).path;
                let scratch = self.situation.scratch;
                let is_own = |own: &Path| folder.starts_with(own);
                (self.is_home || !is_own(self.situation.project))
                    && !scratch.is_some_and(is_own)
                    && (self.is_temporary(&folder, Extent::Unclear)
                        || self.is_cache(&folder)
                        || is_usual_scrap(&folder.join("x")))
            }
            Spot::Elsewhere(folder, _) => is_temporary_elsewhere(&folder, Extent::Unclear),
            Spot::Nothing | Spot::System => false,
        }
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
        if matches!(harm, Harm::Deletes | Harm::Discards | Harm::Links)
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
        if harm == Harm::Changes {
            // Whatever is put there can be one of them, too.
            return match extent != Extent::Itself && own.are_right_in(path) {
                true => Err(trust::OWN.into()),
                false => Ok(None),
            };
        }
        // What isn't there can't get lost, and a folder isn't replaced by a file. Agents often
        // write helpers outside of the project, and it would be tiresome to be asked each time
        // that one of them changes.
        if harm == Harm::Links && found.is_link {
            return Ok(None);
        }
        let harm = match harm {
            Harm::Links => Harm::Replaces,
            harm => harm,
        };
        let is_there = match extent {
            Extent::Itself => found.kind == Kind::File,
            Extent::Content | Extent::Some { .. } => found.kind == Kind::Folder,
            Extent::Unclear => false,
        };
        // Whatever is put there can be one of them, too.
        if harm == Harm::Replaces && is_there && extent != Extent::Itself && own.are_right_in(path)
        {
            return Err(trust::OWN.into());
        }
        if found.kind == Kind::Nothing
            || harm == Harm::Replaces && !is_there
            || matches!(harm, Harm::Replaces | Harm::Discards) && found.is_recent
        {
            return Ok(None);
        }
        let project = self.situation.project;
        // An agent may do there what it wants, too. Otherwise it would have to ask before it can clean
        // up after itself.
        let is_in_project = path.starts_with(project);
        if self.is_scratch(path) || is_in_project && !self.is_home {
            if harm != Harm::Deletes {
                return Ok(None);
            }
            if !extent.is_partial() && own.are_in(path) {
                return Err(trust::OWN.into());
            }
            return Ok(
                if !extent.is_partial() && self.situation.session.starts_with(path) {
                    Some(", which is the whole project")
                } else if self.has_history(path, extent) {
                    Some(", and with it the project's history")
                } else {
                    None
                },
            );
        }
        let has_project = !extent.is_partial() && project.starts_with(path);
        if !has_project && self.is_temporary(path, extent) {
            return Ok(None);
        }
        // Everybody knows what these are for, but some still keep something there.
        let is_scrap = found.is_recent && is_usual_scrap(path);
        if harm == Harm::Deletes && (is_scrap || self.is_cache(path)) {
            return Ok(None);
        }
        Ok(Some(match is_in_project {
            true => ", which isn't in a project",
            false => ", which is outside the project",
        }))
    }

    /// Whether this is what the repository of the project remembers.
    fn has_history(&self, path: &Path, extent: Extent) -> bool {
        let Ok(inside) = path.strip_prefix(self.situation.project) else {
            return false;
        };
        let mut parts = inside.iter().map(|part| part.to_string_lossy());
        let Some(first) = parts.next() else {
            return extent == Extent::Some { may_be_git: true };
        };
        let has_all = match parts.next() {
            None => !extent.is_partial(),
            Some(part) => HISTORY.iter().any(|name| is_same_name(&part, name)),
        };
        has_all && is_same_name(&first, GIT)
    }

    /// Whether it's in a folder for temporary files. All of such a folder is a different matter:
    /// other programs use it, too.
    pub fn is_temporary(&self, path: &Path, extent: Extent) -> bool {
        let folders = self.temporary.get_or_init(|| {
            let folders = self.situation.start.temporary.iter();
            folders.map(|folder| self.look(folder).path).collect()
        });
        let is_in =
            |folder: &PathBuf| path.starts_with(folder) && (path != folder || extent.is_partial());
        folders.iter().any(is_in)
    }

    /// Whether package managers and the like get it again by themselves.
    pub fn is_cache(&self, path: &Path) -> bool {
        let Some(home) = self.situation.start.home.as_deref() else {
            return false;
        };
        let home = self.look(Path::new(home)).path;
        let mut caches = CACHES.split_whitespace();
        path.strip_prefix(home)
            .is_ok_and(|inside| caches.any(|cache| inside.starts_with(cache)))
    }

    pub fn locate(&self, path: &str, is_remote: bool) -> Spot {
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
                let mut parts = rest.split('/');
                let extent = if parts
                    .clone()
                    .all(|part| part.is_empty() || is_everything(part))
                {
                    Extent::Content
                } else if rest.contains(['*', '?', '[', '{']) {
                    Extent::Some {
                        may_be_git: parts.next().is_some_and(|first| fits(first, GIT)),
                    }
                } else {
                    Extent::Unclear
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

/// In the home folder.
const CACHES: &str = ".npm/_cacache .npm/_npx .npm/_logs .cache/pip .cache/uv .cache/yarn .cache/pnpm \
     .cache/go-build .cache/node-gyp .cache/pre-commit .cache/ccache .cache/sccache \
     .cache/typescript .cache/ms-playwright .cache/puppeteer .cache/Cypress .gradle/caches \
     .gradle/daemon .nuget/packages .cargo/registry .bun/install/cache Library/Caches/pip \
     Library/Caches/uv Library/Caches/Yarn Library/Caches/pnpm Library/Caches/Homebrew \
     Library/Caches/go-build Library/Caches/ms-playwright Library/Developer/Xcode/DerivedData \
     AppData/Local/npm-cache AppData/Local/pip/Cache AppData/Local/uv/cache \
     AppData/Local/Yarn/Cache AppData/Local/NuGet/v3-cache AppData/Local/NuGet/Cache \
     AppData/Local/go-build AppData/Local/node-gyp/Cache AppData/Local/ms-playwright";

/// Whether it's in `C:\temp` or `C:\tmp`.
pub fn is_usual_scrap(path: &Path) -> bool {
    let mut parts = path
        .components()
        .skip_while(|part| matches!(part, Component::Prefix(_) | Component::RootDir));
    let first = parts
        .next()
        .map(|part| part.as_os_str().to_ascii_lowercase());
    cfg!(windows)
        && first.is_some_and(|first| first == "temp" || first == "tmp")
        && parts.next().is_some()
}

/// The same as [`Places::is_temporary`] for a computer that nobody can look at from here.
fn is_temporary_elsewhere(folder: &str, extent: Extent) -> bool {
    let folder = without_parents(folder);
    ["/tmp", "/var/tmp"].iter().any(|temporary| {
        let inside = folder.strip_prefix(temporary);
        inside.is_some_and(|inside| {
            inside.starts_with('/') || inside.is_empty() && extent.is_partial()
        })
    })
}

const GIT: &str = ".git";

/// Whether the case of letters makes no difference for most disks here.
const IGNORES_CASE: bool = cfg!(any(windows, target_os = "macos"));

fn is_same_name(one: &str, other: &str) -> bool {
    match IGNORES_CASE {
        true => one.eq_ignore_ascii_case(other),
        false => one == other,
    }
}

/// Whether a pattern such as `.g*` stands for this name. If a part of it isn't known, nobody can say
/// that, so it doesn't.
pub fn fits(pattern: &str, name: &str) -> bool {
    if pattern.contains(UNKNOWN) {
        return false;
    }
    match IGNORES_CASE {
        true => pattern::fits(&pattern.to_lowercase(), name),
        false => pattern::fits(pattern, name),
    }
}

#[cfg(test)]
mod tests {
    use super::fits;

    #[test]
    fn patterns_fit_names() {
        for (pattern, does_fit) in [
            (".git", true),
            (".*", true),
            (".g*", true),
            ("*", true),
            ("*****************************************t", true),
            (".??*", true),
            (".[!.]*", true),
            (".[^g]*", false),
            (".[a-h]it", true),
            (".[a-f]it", false),
            (".gi[", false),
            (".gitignore", false),
            ("*.log", false),
            (".git?", false),
            ("?", false),
            ("", false),
            ("\0*", false),
        ] {
            assert_eq!(fits(pattern, ".git"), does_fit, "{pattern}");
        }
    }
}
