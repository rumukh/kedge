//! What a command takes away, so that it can be saved before that.
//!
//! It's no problem if that's too much, because what's still there afterwards isn't kept. So wherever only
//! running the command would tell, this is about everything that it could be.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

use sepulkit_saved::{How, Loss, Names, pattern::Pattern};

use super::{
    Kind, SOME, Taken, UNKNOWN,
    places::{Extent, Harm, Places, Spot, is_usual_scrap},
};

/// So many places are in the result, and so many are looked at only because a program gets their names.
const MOST: usize = 1_000;
const MOST_LOOKS: usize = 300;
/// A path with a name that isn't just any text.
const LONGEST: usize = 300;
/// So many folders that code names may have the files that it names.
const MOST_FOLDERS: usize = 8;

/// The user wants what's in there to be gone.
const DESTROYING: &str = "shred srm wipe scrub sdelete sdelete64";

#[derive(Default)]
pub struct Losses {
    /// Whether anybody wants to know. For a question, it makes no difference.
    pub are_wanted: bool,
    all: BTreeSet<Loss>,
    looks: usize,
    /// Whether something in a folder can get lost.
    folders: HashMap<PathBuf, bool>,
    /// Whether something else gets deleted, and nobody can tell what.
    pub is_vague: bool,
    #[cfg(windows)]
    cleared: BTreeSet<PathBuf>,
}

impl Losses {
    fn add(&mut self, loss: Loss) {
        match self.all.len() < MOST {
            true => drop(self.all.insert(loss)),
            false => self.is_vague = true,
        }
    }
}

impl From<Losses> for Taken {
    fn from(losses: Losses) -> Self {
        Self {
            losses: losses.all.into_iter().collect(),
            is_vague: losses.is_vague,
            #[cfg(windows)]
            cleared: losses.cleared,
        }
    }
}

impl Places<'_> {
    /// Takes note of what a program takes away from a path.
    pub fn loses(&self, harm: Harm, program: &str, path: &str, at: &Path, extent: Extent) {
        let how = match harm {
            _ if !self.losses.borrow().are_wanted => return,
            Harm::Opens | Harm::Forgets => return,
            Harm::Changes if extent == Extent::Itself => return,
            _ if DESTROYING.split(' ').any(|it| it == program) => return,
            Harm::Deletes | Harm::Links | Harm::Takes => How::Deletes,
            // Of something that was moved, nobody knows how long it stays there. And what's in a folder
            // doesn't always stay, or nobody says so.
            Harm::Replaces | Harm::Discards | Harm::Changes => How::Replaces,
            Harm::Moves => How::Moves,
            Harm::Switches => How::Switches,
            Harm::Resets | Harm::Touches => How::Resets,
            Harm::Cleans => How::Cleans,
        };
        #[cfg(windows)]
        if matches!(how, How::Deletes | How::Cleans) {
            let cleared = &mut self.losses.borrow_mut().cleared;
            if cleared.len() < MOST {
                cleared.insert(at.into());
            }
        }
        let found = self.look(at);
        let is_itself = extent == Extent::Itself && found.kind == Kind::Folder;
        // Then it's about something in there.
        let is_other = is_itself && matches!(harm, Harm::Replaces | Harm::Links);
        if is_other || self.is_unimportant(&found.path, extent) {
            return;
        }
        // `git clean` is about everything in its folder, so that isn't part of where it runs.
        let path = match how {
            How::Cleans => path.rsplit_once('/').map_or("", |(folder, _)| folder),
            _ => path,
        };
        // And where it runs is a folder, not something anywhere below that.
        let is_git = matches!(how, How::Switches | How::Resets | How::Cleans);
        self.losses.borrow_mut().add(Loss {
            path: at.into(),
            names: names(path).map(|names| Names {
                is_deep: names.is_deep && !is_git,
                ..names
            }),
            how,
            is_guess: match how {
                // What gets there can have other names than what's there.
                How::Replaces => extent == Extent::Content || path.contains(UNKNOWN),
                how => how == How::Moves,
            },
        });
    }

    /// The same if it isn't even certain that it's there.
    pub fn may_replace(&self, path: &str) {
        if self.losses.borrow().are_wanted
            && let Spot::Here(at, extent) = self.locate(path, false)
        {
            self.loses(Harm::Replaces, "", path, &at, extent);
        }
    }

    /// Whether nobody would miss it, or nobody may look at it.
    fn is_unimportant(&self, path: &Path, extent: Extent) -> bool {
        self.is_away(path)
            || self.is_scratch(path)
            || self.is_temporary(path, extent)
            || self.is_cache(path)
            || is_usual_scrap(path)
    }

    /// Something gets deleted, and only running the command would tell what.
    pub fn loses_something(&self) {
        self.losses.borrow_mut().is_vague = true;
    }

    /// The same, but it's most likely in this folder.
    pub fn loses_something_in(&self, folder: &str) {
        self.loses_something();
        self.guess(folder, true);
    }

    /// Takes note of a file that could get another content, or of a folder in which something could be
    /// deleted. Returns whether it's a folder.
    fn guess(&self, path: &str, is_deletion: bool) -> bool {
        self.losses.borrow_mut().looks += 1;
        let has_enough = match &*self.losses.borrow() {
            losses if !losses.are_wanted => return false,
            losses => losses.looks > MOST_LOOKS,
        };
        let Some(place) = self.place_here(path).filter(|_| !has_enough) else {
            return false;
        };
        let above = place.parent().unwrap_or(&place);
        let Some(about) = self
            .can_lose_in(above)
            .then(|| fs::symlink_metadata(&place).ok())
            .flatten()
        else {
            return false;
        };
        let is_folder = about.is_dir();
        if is_folder == is_deletion && (is_folder || about.is_file()) {
            let everything = Names {
                pattern: Pattern::new("*"),
                is_deep: true,
                last: None,
            };
            self.losses.borrow_mut().add(Loss {
                path: place,
                names: is_folder.then_some(everything),
                how: match is_folder {
                    true => How::Deletes,
                    false => How::Replaces,
                },
                is_guess: true,
            });
        }
        is_folder
    }

    /// Only this takes long, because any part of a path could lead to another computer. Once it's clear that
    /// a folder doesn't, everybody may look at what's right in there.
    fn can_lose_in(&self, folder: &Path) -> bool {
        if let Some(known) = self.losses.borrow().folders.get(folder) {
            return *known;
        }
        let found = self.look_once(folder);
        let can = found.kind == Kind::Folder && !self.is_unimportant(&found.path, Extent::Unclear);
        self.losses.borrow_mut().folders.insert(folder.into(), can);
        can
    }

    /// A program gets these names, and nobody knows what it does with them.
    pub fn guess_from<'t>(&self, names: impl Iterator<Item = &'t str>, folder: &str) {
        for name in names.filter(|name| is_likely(name)) {
            self.guess(&inside(folder, name), false);
        }
    }

    /// The same for code. It often puts a path together from a folder and a name.
    pub fn guess_from_code(&self, code: &str, folder: &str, deletes: bool) {
        // What's around them in code has other signs.
        let is_text = |text: &&str| {
            let is_part = |char: char| char.is_alphanumeric() || "._-~/\\".contains(char);
            is_likely(text) && text.starts_with(is_part) && text.ends_with(is_part)
        };
        let mut texts: Vec<&str> = Vec::new();
        for text in code
            .split(['"', '\'', '`'])
            .filter(is_text)
            .take(MOST_LOOKS)
        {
            if !texts.contains(&text) {
                texts.push(text);
            }
        }
        let mut folders = vec![folder.to_owned()];
        for text in &texts {
            let path = inside(folder, text);
            if self.guess(&path, false) && folders.len() < MOST_FOLDERS {
                folders.push(path);
            }
        }
        for folder in &folders[1..] {
            for text in &texts {
                self.guess(&inside(folder, text), false);
            }
        }
        for folder in folders.iter().filter(|_| deletes) {
            self.guess(folder, true);
        }
    }
}

fn is_likely(name: &str) -> bool {
    let is_other = |char: char| char.is_control() || "<>|*?".contains(char);
    (2..LONGEST).contains(&name.len()) && !name.contains("://") && !name.contains(is_other)
}

fn inside(folder: &str, path: &str) -> String {
    let path = path.replace("\\\\", "/").replace('\\', "/");
    let is_absolute = path.starts_with('/') || path.chars().nth(1) == Some(':');
    match is_absolute {
        true => path,
        false => format!(
            "{}/{}",
            folder.trim_end_matches('/'),
            path.trim_start_matches("./")
        ),
    }
}

/// Which things in a folder are meant, if a path has a pattern.
fn names(path: &str) -> Option<Names> {
    let at = path.find([UNKNOWN, '*', '?', '[', '{'])?;
    let start = path[..at].rfind('/').map_or(0, |slash| slash + 1);
    let (part, after) = match path[start..].split_once('/') {
        Some((part, after)) => (part, Some(after).filter(|it| !it.is_empty())),
        None => (&path[start..], None),
    };
    let pattern = |part: &str| {
        // Each shell has its own rules for the others.
        let is_simple = !part.contains(['{', '(', '\\']) && !part.contains("[[");
        Pattern::new(&if is_simple {
            part.replace(SOME, "*").replace(UNKNOWN, "*")
        } else {
            "*".into()
        })
    };
    Some(Names {
        pattern: pattern(part),
        is_deep: part.contains(UNKNOWN),
        last: after.map(|it| pattern(it.rsplit('/').next().unwrap_or_default())),
    })
}
