//! Finds files for `@` in a prompt.
//!
//! It knows the files of a folder like Git does: whatever `.gitignore` hides isn't there. Reading a
//! large project takes a moment, so it's remembered, and there are answers before it's done.

use std::{
    cmp::Reverse,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use ignore::{WalkBuilder, WalkState};
use sepulkit_link::extension::{FoundFile, FoundFiles};
use tokio::{
    sync::watch,
    task::spawn_blocking,
    time::{sleep, timeout},
};

/// What was read this long ago is still good. Agents create files all the time.
const FRESH: Duration = Duration::from_secs(4);

/// How long an answer waits for more.
const PATIENCE: Duration = Duration::from_millis(150);

/// Nobody finds anything in more, and they need a lot of memory.
const MOST_FILES: usize = 300_000;

/// So many folders are remembered, for so long after somebody has asked for the last time.
const MOST_FOLDERS: usize = 4;
const LONGEST_MEMORY: Duration = Duration::from_secs(120);

/// If nobody has asked for this long, nobody waits for the rest either.
const LONGEST_INTEREST: Duration = Duration::from_secs(10);

/// No list on a screen is longer.
const MOST_ANSWERS: usize = 1_000;

/// It's cheap to clone, and all clones know the same.
#[derive(Clone, Default)]
pub struct Finder(Arc<Mutex<HashMap<PathBuf, Folder>>>);

/// In the order in which they were read.
type Files = Vec<Arc<Vec<FoundFile>>>;

struct Folder {
    asked_at: Instant,
    /// All files, and when they were read.
    known: Option<(Files, Instant)>,
    /// Somebody is reading it at the moment.
    reading: Option<Reading>,
}

struct Reading {
    files: Files,
    /// Closes when it's over.
    end: watch::Receiver<()>,
}

impl Finder {
    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Folder>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `is_again` says that this client has just asked the same. Then it has seen what's known, and
    /// this waits for something better.
    pub async fn find(
        &self,
        folder: &Path,
        text: String,
        most: usize,
        is_again: bool,
    ) -> FoundFiles {
        if let Some((mut end, has_old)) = self.look(folder)
            && (is_again || !has_old)
        {
            let _ = timeout(PATIENCE, end.changed()).await;
        }
        let (files, is_complete) = self.known(folder);
        self.forget_later(folder.to_owned());
        let best = spawn_blocking(move || best(&files, &text, most.min(MOST_ANSWERS)));
        FoundFiles {
            files: best.await.unwrap_or_default(),
            is_complete,
        }
    }

    /// Starts to read the folder if that's necessary. Returns how to see that it's over, and whether
    /// there's something from last time.
    fn look(&self, folder: &Path) -> Option<(watch::Receiver<()>, bool)> {
        let mut folders = self.lock();
        if folders.len() >= MOST_FOLDERS && !folders.contains_key(folder) {
            let oldest = folders.iter().min_by_key(|(_, it)| it.asked_at);
            if let Some(oldest) = oldest.map(|(folder, _)| folder.clone()) {
                folders.remove(&oldest);
            }
        }
        let known = folders.entry(folder.to_owned()).or_insert_with(|| Folder {
            asked_at: Instant::now(),
            known: None,
            reading: None,
        });
        known.asked_at = Instant::now();
        if known.is_fresh() {
            return None;
        }
        let end = match &known.reading {
            Some(reading) => reading.end.clone(),
            None => {
                let (over, end) = watch::channel(());
                known.reading = Some(Reading {
                    files: Vec::new(),
                    end: end.clone(),
                });
                let (finder, folder) = (self.clone(), folder.to_owned());
                thread::spawn(move || finder.read(&folder, over));
                end
            }
        };
        Some((end, known.known.is_some()))
    }

    /// What's known at the moment, and whether that's all.
    fn known(&self, folder: &Path) -> (Files, bool) {
        let folders = self.lock();
        let Some(folder) = folders.get(folder) else {
            return (Vec::new(), false);
        };
        match (&folder.known, &folder.reading) {
            // An older answer is better than half of a new one.
            (Some((files, _)), _) => (files.clone(), folder.is_fresh()),
            (None, Some(reading)) => (reading.files.clone(), false),
            (None, None) => (Vec::new(), false),
        }
    }

    /// Drops `over` at the end, which tells everyone who waits.
    fn read(&self, folder: &Path, over: watch::Sender<()>) {
        // The folder may be forgotten before this is done, and then somebody else may be reading it
        // once more.
        let mine = over.subscribe();
        let is_mine = |reading: &Reading| reading.end.same_channel(&mine);
        let is_complete = walk(folder, |files| {
            let mut folders = self.lock();
            let Some(known) = folders.get_mut(folder) else {
                return false;
            };
            let Some(reading) = known.reading.as_mut().filter(|it| is_mine(it)) else {
                return false;
            };
            reading.files.push(files.into());
            known.asked_at.elapsed() < LONGEST_INTEREST
        });
        if let Some(known) = self.lock().get_mut(folder)
            && let Some(reading) = known.reading.take_if(|it| is_mine(it))
            && is_complete
        {
            known.known = Some((reading.files, Instant::now()));
        }
        drop(over);
    }

    fn forget_later(&self, folder: PathBuf) {
        let finder = self.clone();
        tokio::spawn(async move {
            sleep(LONGEST_MEMORY).await;
            let mut folders = finder.lock();
            let is_old = |it: &Folder| it.asked_at.elapsed() >= LONGEST_MEMORY;
            if folders.get(&folder).is_some_and(is_old) {
                folders.remove(&folder);
            }
        });
    }
}

impl Folder {
    fn is_fresh(&self) -> bool {
        let known = self.known.as_ref();
        known.is_some_and(|(_, read_at)| read_at.elapsed() < FRESH)
    }
}

/// Gives all files to `take`, some at a time. Returns false if that didn't want any more.
fn walk(folder: &Path, mut take: impl FnMut(Vec<FoundFile>) -> bool) -> bool {
    const AT_ONCE: usize = 1_024;
    let (sender, found) = mpsc::sync_channel::<FoundFile>(AT_ONCE);
    let walk = WalkBuilder::new(folder)
        // Such as `.github`. But nobody writes about what's in `.git`.
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .threads(thread::available_parallelism().map_or(2, |count| count.get().clamp(2, 4)))
        .build_parallel();
    thread::scope(|scope| {
        scope.spawn(move || {
            walk.run(|| {
                let sender = sender.clone();
                Box::new(move |entry| {
                    let Ok(entry) = entry else {
                        return WalkState::Continue;
                    };
                    let Some(path) = relative(folder, entry.path()) else {
                        return WalkState::Continue;
                    };
                    let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
                    match sender.send(FoundFile { path, is_folder }) {
                        Ok(()) => WalkState::Continue,
                        Err(_) => WalkState::Quit,
                    }
                })
            });
        });
        let mut count = 0;
        let mut is_wanted = true;
        while is_wanted
            && count < MOST_FILES
            && let Ok(file) = found.recv()
        {
            let mut files = vec![file];
            files.extend(found.try_iter().take(AT_ONCE));
            count += files.len();
            is_wanted = take(files);
        }
        // This ends the walk, if it isn't over.
        drop(found);
        is_wanted
    })
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let path = path.strip_prefix(root).ok()?.to_str()?;
    if path.is_empty() {
        return None;
    }
    Some(match cfg!(windows) {
        true => path.replace('\\', "/"),
        false => path.to_owned(),
    })
}

/// The files that fit, the best ones first.
fn best(files: &Files, text: &str, most: usize) -> Vec<FoundFile> {
    let text = text.replace('\\', "/").to_lowercase();
    let files = files.iter().flat_map(|files| files.iter());
    let ranked = files.filter_map(|file| {
        let rank = rank(file, &text)?;
        // Of two that fit equally well, it's usually the shorter one.
        Some(((rank, file.path.len(), &file.path), file))
    });
    let mut ranked: Vec<_> = ranked.collect();
    if ranked.len() > most {
        ranked.select_nth_unstable_by(most, |a, b| a.0.cmp(&b.0));
        ranked.truncate(most);
    }
    ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    ranked.into_iter().map(|(_, file)| file.clone()).collect()
}

/// How well a file fits. Less is better, and `None` doesn't fit at all.
fn rank(file: &FoundFile, text: &str) -> Option<(u8, Reverse<bool>)> {
    // The project itself is more interesting than what's deep inside.
    if text.is_empty() {
        let depth = file.path.matches('/').count();
        return Some((
            u8::try_from(depth).unwrap_or(u8::MAX),
            Reverse(file.is_folder),
        ));
    }
    let path = file.path.to_lowercase();
    let name = path.rsplit('/').next().unwrap_or(&path);
    let rank = if name == text {
        0
    } else if name.starts_with(text) {
        1
    } else if name.contains(text) {
        2
    } else if path.contains(text) {
        3
    } else if has_letters(name, text) {
        4
    } else if has_letters(&path, text) {
        5
    } else {
        return None;
    };
    Some((rank, Reverse(false)))
}

/// Whether all letters are in there in this order, as in `frlo` for `frame/look.rs`.
fn has_letters(path: &str, text: &str) -> bool {
    let mut letters = path.chars();
    text.chars().all(|wanted| letters.any(|it| it == wanted))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn found(paths: &[&str]) -> Files {
        let paths = paths.iter().map(|path| FoundFile {
            path: path.trim_end_matches('/').into(),
            is_folder: path.ends_with('/'),
        });
        vec![Arc::new(paths.collect())]
    }

    fn paths(files: &[FoundFile]) -> Vec<&str> {
        files.iter().map(|file| &*file.path).collect()
    }

    #[test]
    fn a_search_that_was_forgotten_doesnt_mix_with_the_next_one() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.txt"), "").unwrap();
        let (_next, end) = watch::channel(());
        let finder = Finder::default();
        let next = Folder {
            asked_at: Instant::now(),
            known: None,
            reading: Some(Reading {
                files: Vec::new(),
                end,
            }),
        };
        finder.lock().insert(folder.path().to_owned(), next);
        let (forgotten, _) = watch::channel(());
        finder.read(folder.path(), forgotten);
        let folders = finder.lock();
        let next = &folders[folder.path()];
        assert!(next.known.is_none());
        assert_eq!(next.reading.as_ref().unwrap().files.len(), 0);
    }

    #[test]
    fn names_count_more_than_folders() {
        let all = found(&[
            "look/readme.md",
            "src/view/frame/look.rs",
            "src/view/look.rs",
            "src/view/overlook.rs",
            "src/lib.rs",
            "l/o/o/k.txt",
        ]);
        let expected = [
            "src/view/look.rs",
            "src/view/frame/look.rs",
            "src/view/overlook.rs",
            "look/readme.md",
        ];
        assert_eq!(paths(&best(&all, "LOOK", 4)), expected);
        assert_eq!(paths(&best(&all, r"view\look", 1)), ["src/view/look.rs"]);
        assert_eq!(paths(&best(&all, "frlo", 9)), ["src/view/frame/look.rs"]);
        assert_eq!(best(&all, "nothing", 9), []);
    }

    #[test]
    fn without_a_text_it_starts_at_the_top() {
        let all = found(&["src/lib.rs", "b.md", "src/", "a.md"]);
        assert_eq!(paths(&best(&all, "", 3)), ["src", "a.md", "b.md"]);
    }

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }

    /// Asks again until the answer is complete, like a client.
    async fn ask(finder: &Finder, folder: &Path, text: &str) -> Vec<String> {
        let mut is_again = false;
        loop {
            let found = finder.find(folder, text.into(), 20, is_again).await;
            if found.is_complete {
                return found.files.into_iter().map(|file| file.path).collect();
            }
            is_again = true;
        }
    }

    #[tokio::test]
    async fn it_reads_what_git_would_and_remembers_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        write(
            root,
            &[
                (".git/config", ""),
                (".gitignore", "target\n"),
                (".github/ci.yml", ""),
                ("target/app.exe", ""),
                ("src/main.rs", ""),
            ],
        );
        let finder = Finder::default();
        let expected = [
            "src",
            ".github",
            ".gitignore",
            "src/main.rs",
            ".github/ci.yml",
        ];
        assert_eq!(ask(&finder, root, "").await, expected);

        // It doesn't ask the disk again for every letter, and what's old is there at once.
        write(root, &[("new.rs", "")]);
        assert_eq!(ask(&finder, root, "new").await, [""; 0]);
        let old = Instant::now().checked_sub(FRESH).unwrap();
        finder
            .lock()
            .get_mut(root)
            .unwrap()
            .known
            .as_mut()
            .unwrap()
            .1 = old;
        let first = finder.find(root, "new".into(), 20, false).await;
        assert!(first.files.is_empty() && !first.is_complete);
        assert_eq!(ask(&finder, root, "new").await, ["new.rs"]);
    }

    #[tokio::test]
    async fn an_unknown_folder_has_no_files() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing");
        assert_eq!(ask(&Finder::default(), &missing, "").await, [""; 0]);
    }

    #[tokio::test]
    async fn only_a_few_folders_are_remembered() {
        let folder = tempfile::tempdir().unwrap();
        let finder = Finder::default();
        for name in ["a", "b", "c", "d", "e", "f"] {
            let folder = folder.path().join(name);
            write(&folder, &[("x.md", "")]);
            assert_eq!(ask(&finder, &folder, "").await, ["x.md"]);
        }
        assert_eq!(finder.lock().len(), MOST_FOLDERS);
    }
}
