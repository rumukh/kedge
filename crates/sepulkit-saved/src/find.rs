//! Finds the files that a command takes away for good.
//!
//! It's no problem if that's too many: what's still there after the command isn't kept.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fs::{self, Metadata},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime},
};

use sepulkit_paths as paths;

use crate::{NotSaved, builds, git, pattern::Pattern, system};

/// Nobody looks at more of them.
const MOST: usize = 100_000;
/// If nobody knows whether something gets lost, nobody should wait long for it.
const LONGEST_GUESS: Duration = Duration::from_secs(2);
const LONGEST_COPYING: Duration = Duration::from_secs(1);

/// Something that a command takes away. Links are followed in the path, but not at its end.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Loss {
    pub path: PathBuf,
    /// If it's only about some of what's in this folder.
    pub names: Option<Names>,
    pub how: How,
    /// Whether nobody knows what happens to it, for example because the command only names it.
    pub is_guess: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Names {
    pub pattern: Pattern,
    /// Whether it's about what has such a name anywhere in there.
    pub is_deep: bool,
    /// If the path goes on after that, the last name in it. Such a path can lead through a link.
    pub last: Option<Pattern>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum How {
    Deletes,
    /// It only moves. But if several of them get the same name, only the last one is left.
    Moves,
    /// The file gets another content, or it goes to where it can be gone soon.
    Replaces,
    /// Git puts its own version in the place of files that it should ignore. It refuses that for all others that
    /// it doesn't have. For this and the next two, the path is where git runs.
    Switches,
    /// The same for whatever it doesn't have.
    Resets,
    /// Git deletes files that it doesn't know or should ignore.
    Cleans,
}

impl How {
    fn is_git(self) -> bool {
        matches!(self, Self::Switches | Self::Resets | Self::Cleans)
    }
}

#[derive(Clone, Debug)]
pub struct File {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Whether somebody has named just this one, and not a folder that it's in.
    pub is_named: bool,
    /// A second name isn't enough, because the command can write into the file.
    pub needs_copy: bool,
    /// The same, but that's only a guess.
    pub may_need_copy: bool,
    pub is_guess: bool,
    /// Most likely, it's only somewhere else afterwards.
    pub only_moves: bool,
    /// Whether its content is on this computer, and not only in the cloud.
    pub is_here: bool,
}

/// What gets lost. If git has it, or if a build makes it again, it isn't in here.
#[derive(Debug, Default)]
pub struct Found {
    pub files: Vec<File>,
    /// Empty folders. Without `refs`, for example, git doesn't take a repository for one.
    pub folders: Vec<PathBuf>,
    /// What else can't be kept, and why.
    pub others: Vec<NotSaved>,
    /// Where nobody has looked at everything. So nobody can tell whether something of it is lost.
    pub unseen: Vec<NotSaved>,
    /// Nobody waits longer for files that are only a guess.
    pub guesses_end: Option<Instant>,
}

/// `git` prepares a call with the variables that it needs.
pub fn find(losses: &[Loss], git: &dyn Fn() -> Command, until: Instant) -> Found {
    let mut search = Search {
        git,
        until,
        gone: Vec::new(),
        silent: HashSet::new(),
        asked: HashSet::new(),
        built: HashMap::new(),
        open: Vec::new(),
        known: HashMap::new(),
        found: Found::default(),
    };
    // What's certain comes first, because there's only so much room and time.
    for is_guess in [false, true] {
        if is_guess {
            search.until = until.min(Instant::now() + LONGEST_GUESS);
        }
        let losses = losses.iter().filter(|it| it.is_guess == is_guess);
        let losses: Vec<Loss> = losses.flat_map(|it| search.without_pattern(it)).collect();
        let goes = |it: &&Loss| matches!(it.how, How::Deletes | How::Replaces);
        let goes = |it: &&Loss| goes(it) && it.names.is_none() && !it.is_guess;
        let gone = losses.iter().filter(goes).map(|it| place_of(&it.path));
        search.gone.extend(gone);
        for loss in &losses {
            search.one(loss);
        }
        search.finish();
    }
    let mut found = search.found;
    // If there isn't enough room or time for all of it, what's certain is more important, then what somebody has
    // named, and then what has changed last. If git couldn't tell, that's most likely what it doesn't have.
    found
        .files
        .sort_by_key(|it| (it.is_guess, !it.is_named, Reverse(it.modified)));
    found.guesses_end = Some(Instant::now() + LONGEST_COPYING);
    found
}

struct Search<'a> {
    git: &'a dyn Fn() -> Command,
    until: Instant,
    /// What goes as a whole. If a repository is in there, nobody has anything of it any more.
    gone: Vec<PathBuf>,
    /// Checkouts that git can't tell anything about.
    silent: HashSet<PathBuf>,
    /// Checkouts in which git itself throws something away.
    asked: HashSet<(PathBuf, How)>,
    /// Whether a build makes the whole folder.
    built: HashMap<PathBuf, bool>,
    /// What nobody has looked at yet. Git is asked only once for each checkout.
    open: Vec<Open>,
    /// Where each of the files is in `found`.
    known: HashMap<PathBuf, usize>,
    found: Found,
}

/// A file or a folder that a command takes away.
struct Open {
    path: PathBuf,
    about: Metadata,
    loss: Loss,
    /// The checkout that it's in, if git can say something about it.
    top: Option<PathBuf>,
}

/// What git has said about a checkout.
struct Answer {
    changes: Vec<git::Change>,
    /// Where each of them is, by the name that it has on the disk.
    by_name: HashMap<PathBuf, usize>,
}

impl Search<'_> {
    /// Everything that a pattern fits, as if somebody had named it.
    fn without_pattern(&mut self, loss: &Loss) -> Vec<Loss> {
        let Some(names) = loss.names.as_ref().filter(|it| !it.is_deep) else {
            return vec![loss.clone()];
        };
        let mut all = Vec::new();
        for name in self.names_in(&loss.path) {
            if !names.pattern.fits(&name.to_string_lossy()) {
                continue;
            }
            let path = loss.path.join(&name);
            if name == ".git" {
                self.misses_repository(&path);
                continue;
            }
            let anywhere = |last: &Pattern| Names {
                pattern: last.clone(),
                is_deep: true,
                last: None,
            };
            let is_file = || fs::symlink_metadata(&path).is_ok_and(|it| it.is_file());
            let leads_away = || paths::away_from(&loss.path, &path).is_some();
            // Git goes through a link, too.
            let goes_through = names.last.is_some() || loss.how.is_git();
            if goes_through && (is_file() || leads_away()) {
                continue;
            }
            all.push(Loss {
                path: match goes_through {
                    true => paths::real(&path).unwrap_or(path),
                    false => path,
                },
                names: names.last.as_ref().map(anywhere),
                ..loss.clone()
            });
        }
        all
    }

    fn one(&mut self, loss: &Loss) {
        if !loss.how.is_git() {
            return self.all(&loss.path, loss);
        }
        let top = paths::real(&loss.path).ok().and_then(|path| top_of(&path));
        let Some(top) = top.filter(|top| self.asked.insert((top.clone(), loss.how))) else {
            return;
        };
        if let Ok(about) = fs::symlink_metadata(&top) {
            self.open.push(Open {
                path: top.clone(),
                about,
                loss: loss.clone(),
                top: Some(top),
            });
        }
    }

    /// A file, or everything in a folder.
    fn all(&mut self, path: &Path, loss: &Loss) {
        let Ok(about) = fs::symlink_metadata(path) else {
            return;
        };
        // What a link leads to is still there.
        if about.is_symlink() {
            return;
        }
        // `readme.md` can also mean `README.md`, and nobody wants it back with another name.
        let path = paths::real(path).unwrap_or_else(|_| path.into());
        if self.is_in_build(&path) {
            return;
        }
        let top = self.checkout_of(&path);
        if top.as_ref() == Some(&path) && loss.names.is_some() {
            self.misses_repository(&path.join(".git"));
        }
        self.open.push(Open {
            path,
            about,
            loss: loss.clone(),
            top,
        });
    }

    /// The top folder of the checkout that something is in, unless the repository goes as well.
    fn checkout_of(&self, path: &Path) -> Option<PathBuf> {
        let top = top_of(path)?;
        // Git doesn't say anything about its own things.
        let mut inside = path.strip_prefix(&top).ok()?.iter();
        if inside.any(|name| name == ".git") {
            return None;
        }
        let common = paths::real(&paths::repository(&top)?.common).ok()?;
        let goes = self.gone.iter().any(|gone| paths::is_in(&common, gone));
        (!goes && !self.silent.contains(&top)).then_some(top)
    }

    /// Finds out what's lost of everything that's still open.
    fn finish(&mut self) {
        while !self.open.is_empty() {
            let open = std::mem::take(&mut self.open);
            let mut wanted: HashMap<&PathBuf, Vec<&Open>> = HashMap::new();
            for it in &open {
                if let Some(top) = &it.top {
                    wanted.entry(top).or_default().push(it);
                }
            }
            let answers = wanted.into_iter();
            let answers = answers.map(|(top, wanted)| (top.clone(), self.answer(top, &wanted)));
            let answers: HashMap<PathBuf, Option<Answer>> = answers.collect();
            let silent = answers.iter().filter(|(_, answer)| answer.is_none());
            self.silent.extend(silent.map(|(top, _)| top.clone()));
            for it in open {
                let answer = it.top.as_ref().and_then(|top| answers[top].as_ref());
                match (answer, it.about.is_dir()) {
                    (Some(answer), true) => self.ask_about_folder(answer, &it.path, &it.loss),
                    (Some(answer), false) => self.ask_about_file(answer, it),
                    // It hardly ever takes something away.
                    (None, _) if it.loss.how == How::Switches => {}
                    (None, true) => self.walk(&it.path, false, &it.loss),
                    (None, false) => self.add(it.path, &it.about, &it.loss, true),
                }
            }
        }
    }

    fn answer(&self, top: &Path, wanted: &[&Open]) -> Option<Answer> {
        // If git takes too long, there has to be time left to save everything instead.
        let now = Instant::now();
        let until = now + self.until.saturating_duration_since(now) / 2;
        let paths: Vec<PathBuf> = wanted.iter().map(|it| it.path.clone()).collect();
        let changes = git::changes((self.git)(), top, &paths, until)?;
        let has_files = wanted.iter().any(|it| !it.about.is_dir());
        let named = changes.iter().enumerate().filter(|_| has_files);
        let by_name = named.filter_map(|(at, it)| Some((paths::real(&it.path).ok()?, at)));
        let by_name = by_name.collect();
        Some(Answer { changes, by_name })
    }

    fn ask_about_file(&mut self, answer: &Answer, it: Open) {
        let mut above = it.path.ancestors();
        let change = above.find_map(|it| answer.by_name.get(it));
        let change = change.map(|at| &answer.changes[*at]);
        // Otherwise, git has it.
        if change.is_some_and(|it| !(it.is_folder && self.is_built(&it.path, it.is_ignored))) {
            self.add(it.path, &it.about, &it.loss, true);
        }
    }

    fn ask_about_folder(&mut self, answer: &Answer, path: &Path, loss: &Loss) {
        if !loss.how.is_git() && !loss.is_guess {
            self.repositories(path, &answer.changes, loss);
        }
        for change in &answer.changes {
            // It can also be a folder further up.
            let is_above = paths::is_in(path, &change.path);
            if !is_above && !paths::is_in(&change.path, path) {
                continue;
            }
            let Ok(about) = fs::symlink_metadata(&change.path) else {
                continue;
            };
            let is_left_alone = match loss.how {
                // It only replaces what's in its way, and that's hardly ever in a folder that it should ignore.
                // But that can have a lot in it.
                How::Switches => about.is_dir() || !change.is_ignored,
                How::Resets => about.is_dir() && change.is_ignored,
                _ => false,
            };
            if is_left_alone {
                continue;
            }
            if !about.is_dir() {
                self.add(change.path.clone(), &about, loss, false);
            } else if !is_above || !self.is_built(&change.path, change.is_ignored) {
                let from = if is_above { path } else { &change.path };
                self.walk(from, change.is_ignored, loss);
            }
        }
    }

    /// Other repositories in a folder that git has in its list. It says nothing about what's in there, or that
    /// all of their commits go as well.
    fn repositories(&mut self, path: &Path, changes: &[git::Change], loss: &Loss) {
        // These folders aren't in its list.
        let new = changes.iter().filter(|it| it.is_folder);
        let new: HashSet<&Path> = new.map(|it| &*it.path).collect();
        if path.ancestors().any(|it| new.contains(it)) {
            return;
        }
        let mut open = vec![path.to_owned()];
        while let Some(folder) = open.pop() {
            if Instant::now() > self.until {
                return self.misses_some_in(path, loss);
            }
            let is_folder = |it: &fs::DirEntry| it.file_type().is_ok_and(|kind| kind.is_dir());
            let inside = fs::read_dir(folder).into_iter().flatten().flatten();
            for folder in inside.filter(is_folder).map(|it| it.path()) {
                if folder.ends_with(".git") || new.contains(&*folder) {
                    continue;
                }
                match fs::symlink_metadata(folder.join(".git")) {
                    Ok(_) => self.all(&folder, loss),
                    Err(_) => open.push(folder),
                }
            }
        }
    }

    fn misses_some_in(&mut self, folder: &Path, loss: &Loss) {
        let missed = NotSaved {
            path: folder.into(),
            why: "it takes too long to look at all of it".into(),
        };
        if loss.how != How::Moves && !self.found.unseen.contains(&missed) {
            self.found.unseen.push(missed);
        }
    }

    fn misses(&mut self, path: PathBuf, why: &str) {
        let why = why.into();
        self.found.others.push(NotSaved { path, why });
    }

    /// Most patterns don't mean this, and most programs leave it alone. If it's gone afterwards, so is
    /// everything that git has.
    fn misses_repository(&mut self, path: &Path) {
        // In other worktrees and in submodules, it's only a file that says where the repository is.
        if fs::symlink_metadata(path).is_ok_and(|it| it.is_dir()) {
            // Without this file, git doesn't take it for a repository.
            self.misses(path.join("HEAD"), "a whole repository");
        }
    }

    /// If nobody may look into it, somebody else can still delete what's there.
    fn names_in(&mut self, folder: &Path) -> Vec<OsString> {
        names_in(folder).unwrap_or_else(|error| {
            let is_gone = [ErrorKind::NotFound, ErrorKind::NotADirectory].contains(&error.kind());
            if !is_gone {
                self.misses(folder.into(), &error.to_string());
            }
            Vec::new()
        })
    }

    fn is_built(&self, folder: &Path, is_ignored: bool) -> bool {
        builds::is_built(folder, &names_in(folder).unwrap_or_default(), is_ignored)
    }

    /// Whether a folder above it is like that, in the same checkout.
    fn is_in_build(&mut self, path: &Path) -> bool {
        let top = top_of(path);
        let folders = path.ancestors();
        let mut folders = folders.take_while(|it| Some(*it) != top.as_deref()).skip(1);
        folders.any(|folder| {
            let look = || builds::is_built(folder, &names_in(folder).unwrap_or_default(), false);
            *self.built.entry(folder.into()).or_insert_with(look)
        })
    }

    /// Everything in a folder that git doesn't have.
    fn walk(&mut self, top: &Path, is_ignored: bool, loss: &Loss) {
        let mut open = VecDeque::from([top.to_owned()]);
        while let Some(folder) = open.pop_front() {
            let missed = self.found.others.len();
            let names = self.names_in(&folder);
            if builds::is_built(&folder, &names, is_ignored) || self.found.others.len() > missed {
                continue;
            }
            if names.is_empty() && loss.how == How::Deletes && loss.names.is_none() {
                self.found.folders.push(folder);
                continue;
            }
            if names.iter().any(|name| name == ".git") {
                // It moves as a whole.
                if loss.how == How::Moves {
                    continue;
                }
                // Git mostly leaves other repositories alone.
                if loss.how.is_git() && !self.silent.contains(&folder) {
                    self.misses(folder.join(".git"), "a repository of its own");
                    continue;
                }
                // The repository of a worktree is somewhere else.
                if self.checkout_of(&folder).is_some_and(|it| it == folder) {
                    self.all(&folder, loss);
                    continue;
                }
                if loss.names.is_some() {
                    self.misses_repository(&folder.join(".git"));
                }
            }
            for name in names {
                if name == ".git" && (loss.how.is_git() || loss.names.is_some()) {
                    continue;
                }
                if self.known.len() >= MOST || Instant::now() > self.until {
                    return self.misses_some_in(top, loss);
                }
                let path = folder.join(name);
                match fs::symlink_metadata(&path) {
                    Ok(about) if about.is_dir() => open.push_back(path),
                    Ok(about) => self.add(path, &about, loss, false),
                    Err(_) => {}
                }
            }
        }
    }

    fn add(&mut self, path: PathBuf, about: &Metadata, loss: &Loss, is_named: bool) {
        let is_meant = |names: &Names| {
            let inside = path.strip_prefix(&loss.path).unwrap_or(&path);
            let mut parts = inside.iter().map(|name| name.to_string_lossy());
            parts.any(|name| names.pattern.fits(&name))
        };
        if !loss.names.as_ref().is_none_or(is_meant) {
            return;
        }
        let needs_copy = loss.how == How::Replaces && !loss.is_guess;
        let may_need_copy = loss.how == How::Replaces && loss.is_guess;
        if let Some(at) = self.known.get(&path) {
            let known = &mut self.found.files[*at];
            known.needs_copy |= needs_copy;
            known.may_need_copy |= may_need_copy;
            known.only_moves &= loss.how == How::Moves;
            return;
        }
        if !about.is_file() {
            return;
        }
        self.known.insert(path.clone(), self.found.files.len());
        self.found.files.push(File {
            path,
            size: about.len(),
            modified: about.modified().ok(),
            is_named,
            needs_copy,
            may_need_copy,
            is_guess: loss.is_guess,
            only_moves: loss.how == How::Moves,
            is_here: system::is_here(about),
        });
    }
}

fn names_in(folder: &Path) -> io::Result<Vec<OsString>> {
    let entries = fs::read_dir(folder)?;
    entries.map(|entry| Ok(entry?.file_name())).collect()
}

/// Where something really is. If it's a link itself, this isn't about what it leads to.
fn place_of(path: &Path) -> PathBuf {
    let real = |above| Some(paths::real(above).ok()?.join(path.file_name()?));
    path.parent().and_then(real).unwrap_or_else(|| path.into())
}

fn top_of(path: &Path) -> Option<PathBuf> {
    let has_one = |folder: &&Path| fs::symlink_metadata(folder.join(".git")).is_ok();
    path.ancestors().find(has_one).map(Into::into)
}
