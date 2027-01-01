//! What still has to happen if this process dies while it replaces several files.
//!
//! Before the first one is replaced, each new content is complete in a draft next to its file, and a plan says
//! where all of them belong. As soon as that has its name, everything in it is decided. If this process dies before,
//! nothing has happened. If it dies later, the next one [finishes](finish) it. So nobody ever finds only a part of a
//! change, except while it happens.

use std::{
    ffi::OsStr,
    fs::{self, File, Metadata},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU32, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::{patiently, system};

/// The folder with the plans of this process. Without one, there are none, and only a process that isn't killed
/// changes all files or none.
#[derive(Default)]
pub struct Journal(OnceLock<PathBuf>);

#[derive(Default, Serialize, Deserialize)]
pub struct Plan {
    /// In this order. If a draft isn't there any more, it's in its place already.
    pub moves: Vec<Move>,
    /// Drafts that nobody needs any more.
    pub unneeded: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize)]
pub struct Move {
    draft: PathBuf,
    file: PathBuf,
    /// If the file doesn't look like this any more, somebody else has changed it. Without this, there was none.
    before: Option<Look>,
}

/// What a file looks like from outside.
#[derive(PartialEq, Serialize, Deserialize)]
struct Look {
    length: u64,
    modified: Option<SystemTime>,
}

/// A plan on the disk.
pub struct Decided(PathBuf);

impl Journal {
    /// The plans go into this folder. Nobody else may write there, because the next process does what they say.
    pub fn open(&self, folder: PathBuf) {
        let _ = self.0.set(folder);
    }

    /// Saves a plan, and with `stay`, its drafts outlive this process. Afterwards it's decided. If this fails,
    /// nothing is.
    pub fn decide(
        &self,
        plan: &Plan,
        stay: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Option<Decided>> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let Some(folder) = self.0.get() else {
            return stay().map(|()| None);
        };
        fs::create_dir_all(folder)?;
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!("{}-{number}.json", std::process::id());
        let decided = Decided(folder.join(name));
        decided.replace(plan, stay)?;
        Ok(Some(decided))
    }
}

impl Decided {
    /// The same with another plan. If it fails, the last one still counts.
    pub fn replace(&self, plan: &Plan, stay: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let new = self.0.with_extension("new");
        let save = || {
            let mut file = File::create(&new)?;
            // If this process dies before it's decided, somebody has to know about the drafts.
            file.write_all(&serde_json::to_vec(plan)?)?;
            stay()?;
            system::sync_folders(plan.moves.iter().map(|it| &*it.draft));
            file.sync_data()?;
            drop(file);
            patiently(|| fs::rename(&new, &self.0))
        };
        let saved = save();
        if saved.is_err() {
            let _ = fs::remove_file(&new);
        }
        system::sync_folders([&*self.0].into_iter());
        saved
    }

    /// Everything has happened. If the plan stays, that does no harm, because its drafts are gone.
    pub fn end(self) {
        #[cfg(test)]
        tests::assert_no_draft_is_left(&self.0);
        let _ = patiently(|| fs::remove_file(&self.0));
    }
}

impl Move {
    pub fn new(draft: &Path, file: &Path, before: Option<&Metadata>) -> Self {
        Self {
            draft: draft.into(),
            file: file.into(),
            before: before.map(Look::of),
        }
    }

    fn is_open(&self) -> bool {
        fs::symlink_metadata(&self.draft).is_ok()
    }

    fn fits(&self) -> bool {
        fs::metadata(&self.file).ok().as_ref().map(Look::of) == self.before
    }
}

impl Look {
    fn of(file: &Metadata) -> Self {
        let modified = file.modified().ok();
        Self {
            length: file.len(),
            // Nothing before that can be saved.
            modified: modified.filter(|it| it.duration_since(UNIX_EPOCH).is_ok()),
        }
    }
}

/// Finishes what a process has decided that isn't there any more, and cleans up what it hasn't. Returns what
/// somebody may want to know about it.
pub fn finish(folder: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    // Mostly, it doesn't even exist.
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let plan = fs::read(&path).map(|it| serde_json::from_slice::<Plan>(&it));
        let plan = plan.map(Result::unwrap_or_default).unwrap_or_default();
        let is_decided = path.extension() == Some(OsStr::new("json"));
        let open: Vec<&Move> = plan.moves.iter().filter(|it| it.is_open()).collect();
        // As long as nothing has happened, it doesn't have to, and somebody may have changed a file since.
        let is_wanted = open.len() < plan.moves.len() || open.iter().all(|it| it.fits());
        for it in open.iter().filter(|_| is_decided && is_wanted) {
            let done = match it.fits() {
                true => patiently(|| fs::rename(&it.draft, &it.file)),
                false => Err(io::Error::other("somebody else has changed it since")),
            };
            let file = it.file.display();
            notes.push(match done {
                Ok(()) => format!("{file} has its new content now"),
                Err(problem) => format!("{file} doesn't have its new content: {problem}"),
            });
        }
        let drafts = plan.moves.iter().map(|it| &it.draft);
        // Before that, the last plan still counts, and it may need them.
        let unneeded = plan.unneeded.iter().filter(|_| is_decided);
        for draft in drafts.chain(unneeded) {
            let _ = fs::remove_file(draft);
        }
        let _ = fs::remove_file(&path);
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the plan, nobody would know of it.
    pub fn assert_no_draft_is_left(plan: &Path) {
        let plan: Plan = serde_json::from_slice(&fs::read(plan).unwrap()).unwrap();
        let moves = plan.moves.into_iter().map(|it| it.draft);
        for draft in moves.chain(plan.unneeded) {
            assert!(!draft.exists(), "{}", draft.display());
        }
    }

    /// One of the files couldn't be replaced, so the others get their old content back. If this process dies before
    /// that's decided, the first plan still counts, and it needs all of its drafts.
    #[test]
    fn a_plan_that_is_not_decided_takes_nothing_away() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let plans = folder.join("plans");
        fs::create_dir(&plans).unwrap();
        let write = |name: &str, text: &str| {
            let path = folder.join(name);
            fs::write(&path, text).unwrap();
            path
        };
        let [a, b] = [write("a", "new"), write("b", "old")];
        let (old_a, new_b) = (write(".old a", "old"), write(".new b", "new"));
        let look = |path: &Path| fs::metadata(path).ok();
        let first = Plan {
            moves: vec![
                Move::new(&folder.join(".new a"), &a, None),
                Move::new(&new_b, &b, look(&b).as_ref()),
            ],
            unneeded: Vec::new(),
        };
        let back = Plan {
            moves: vec![Move::new(&old_a, &a, look(&a).as_ref())],
            unneeded: vec![new_b],
        };
        // Windows lists them in this order. Elsewhere, it can be any.
        for (name, plan) in [("1.new", back), ("2.json", first)] {
            fs::write(plans.join(name), serde_json::to_vec(&plan).unwrap()).unwrap();
        }
        let notes = finish(&plans);
        let now = [a, b].map(|path| fs::read_to_string(path).unwrap());
        assert_eq!(now, ["new", "new"], "{notes:?}");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 3, "no draft is left");
        assert_eq!(fs::read_dir(&plans).unwrap().count(), 0);
    }

    /// If nothing has happened yet, it still can be all or nothing. If it has begun, only the rest can be done, but
    /// never over something that somebody else has written since.
    #[test]
    fn what_others_have_changed_since_stays() {
        for has_begun in [false, true] {
            let folder = tempfile::tempdir().unwrap();
            let folder = folder.path();
            let journal = Journal::default();
            journal.open(folder.join("plans"));
            let moves = ["a", "b", "c"].map(|name| {
                let (file, draft) = (folder.join(name), folder.join(format!(".{name}")));
                fs::write(&file, "old").unwrap();
                fs::write(&draft, "new").unwrap();
                Move::new(&draft, &file, fs::metadata(&file).ok().as_ref())
            });
            let plan = Plan {
                moves: moves.into(),
                unneeded: Vec::new(),
            };
            journal.decide(&plan, || Ok(())).unwrap();
            if has_begun {
                fs::rename(folder.join(".a"), folder.join("a")).unwrap();
            }
            fs::write(folder.join("b"), "theirs").unwrap();

            let notes = finish(&folder.join("plans"));
            let now = ["a", "b", "c"].map(|name| fs::read_to_string(folder.join(name)).unwrap());
            let (expected, count) = match has_begun {
                true => (["new", "theirs", "new"], 2),
                false => (["old", "theirs", "old"], 0),
            };
            assert_eq!(now, expected);
            assert_eq!(notes.len(), count, "{notes:?}");
            assert_eq!(fs::read_dir(folder).unwrap().count(), 4, "no draft is left");
            assert_eq!(fs::read_dir(folder.join("plans")).unwrap().count(), 0);
        }
    }
}
