//! Finds files for `@` in a prompt.
//!
//! It knows the files of a folder like Git does: whatever `.gitignore` hides isn't there. Reading a
//! large project takes a moment, so it's remembered, and there are answers before it's done.

use std::{
    cmp::Reverse,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use ignore::{WalkBuilder, WalkState};

/// What was read this long ago is still good. Agents create files all the time.
const FRESH: Duration = Duration::from_secs(4);

/// While a folder is being read, there's an answer this often.
const PROGRESS: Duration = Duration::from_millis(150);

/// Nobody finds anything in more, and they need a lot of memory.
const MOST_FILES: usize = 300_000;

/// So many projects are remembered.
const MOST_FOLDERS: usize = 4;

/// A file or a folder in a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// From the folder of the project on, with `/`.
    pub path: Arc<str>,
    pub is_folder: bool,
}

impl Found {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The folder it's in, or nothing if that's the project.
    pub fn parent(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(parent, _)| parent)
    }
}

type Files = Arc<Vec<Found>>;

struct Known {
    files: Files,
    read_at: Instant,
}

/// It's cheap to clone, and all clones know the same.
#[derive(Clone, Default)]
pub struct Finder {
    known: Arc<Mutex<HashMap<PathBuf, Known>>>,
}

impl Finder {
    /// Gives `answer` the best ones, and whether that's the last word. This takes as long as the
    /// disk needs. It ends early if `answer` returns `false`.
    pub fn find(
        &self,
        folder: &Path,
        text: &str,
        most: usize,
        mut answer: impl FnMut(Vec<Found>, bool) -> bool,
    ) {
        let known = {
            let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            let known = known.get(folder);
            known.map(|known| (known.files.clone(), known.read_at.elapsed() < FRESH))
        };
        let is_known = known.is_some();
        if let Some((files, is_fresh)) = known {
            let goes_on = answer(best(&files, text, most), is_fresh);
            if is_fresh || !goes_on {
                return;
            }
        }
        let mut last = Instant::now();
        let files = read(folder, |files| {
            // An older answer is better than half of a new one.
            if is_known || last.elapsed() < PROGRESS {
                return true;
            }
            let goes_on = answer(best(files, text, most), false);
            last = Instant::now();
            goes_on
        });
        let Some(files) = files else { return };
        answer(best(&files, text, most), true);
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if known.len() >= MOST_FOLDERS && !known.contains_key(folder) {
            let oldest = known.iter().min_by_key(|(_, known)| known.read_at);
            if let Some(oldest) = oldest.map(|(folder, _)| folder.clone()) {
                known.remove(&oldest);
            }
        }
        let read_at = Instant::now();
        let files = Arc::new(files);
        known.insert(folder.to_owned(), Known { files, read_at });
    }
}

/// Reads all files. `None` if `goes_on` said that nobody needs them any more.
fn read(folder: &Path, mut goes_on: impl FnMut(&Vec<Found>) -> bool) -> Option<Vec<Found>> {
    let (sender, found) = mpsc::sync_channel::<Found>(1_024);
    let walk = WalkBuilder::new(folder)
        // Such as `.github`. But nobody writes about what's in `.git`.
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .threads(thread::available_parallelism().map_or(2, |count| count.get().clamp(2, 4)))
        .build_parallel();
    let root = folder.to_owned();
    thread::scope(|scope| {
        scope.spawn(move || {
            walk.run(|| {
                let (sender, root) = (sender.clone(), root.clone());
                Box::new(move |entry| {
                    let Ok(entry) = entry else {
                        return WalkState::Continue;
                    };
                    let Some(path) = relative(&root, entry.path()) else {
                        return WalkState::Continue;
                    };
                    let is_folder = entry.file_type().is_some_and(|kind| kind.is_dir());
                    match sender.send(Found { path, is_folder }) {
                        Ok(()) => WalkState::Continue,
                        Err(_) => WalkState::Quit,
                    }
                })
            });
        });
        let mut files = Vec::new();
        for file in &found {
            files.push(file);
            if files.len() >= MOST_FILES {
                break;
            }
            if files.len().is_multiple_of(256) && !goes_on(&files) {
                drop(found);
                return None;
            }
        }
        drop(found);
        Some(files)
    })
}

fn relative(root: &Path, path: &Path) -> Option<Arc<str>> {
    let path = path.strip_prefix(root).ok()?.to_str()?;
    if path.is_empty() {
        return None;
    }
    Some(match cfg!(windows) {
        true => path.replace('\\', "/").into(),
        false => path.into(),
    })
}

/// The files that fit, the best ones first.
fn best(files: &[Found], text: &str, most: usize) -> Vec<Found> {
    let text = text.replace('\\', "/").to_lowercase();
    let ranked = files.iter().filter_map(|file| {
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
fn rank(file: &Found, text: &str) -> Option<(u8, Reverse<bool>)> {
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

    fn found(paths: &[&str]) -> Vec<Found> {
        let paths = paths.iter().map(|path| Found {
            path: path.trim_end_matches('/').into(),
            is_folder: path.ends_with('/'),
        });
        paths.collect()
    }

    fn paths(files: &[Found]) -> Vec<&str> {
        files.iter().map(|file| &*file.path).collect()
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

    #[test]
    fn it_reads_what_git_would_and_remembers_it() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for (path, text) in [
            (".git/config", ""),
            (".gitignore", "target\n"),
            (".github/ci.yml", ""),
            ("target/app.exe", ""),
            ("src/main.rs", ""),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let finder = Finder::default();
        let find = |text: &str| {
            let mut answers = Vec::new();
            finder.find(root, text, 20, |files, is_last| {
                answers.push((files, is_last));
                true
            });
            answers
        };
        let answers = find("");
        let (files, is_last) = answers.last().unwrap();
        assert!(is_last);
        assert_eq!(
            paths(files),
            [
                "src",
                ".github",
                ".gitignore",
                "src/main.rs",
                ".github/ci.yml"
            ]
        );
        // It doesn't ask the disk again for every letter.
        fs::write(root.join("new.rs"), "").unwrap();
        let answers = find("new");
        assert_eq!(answers, [(Vec::new(), true)]);
    }
}
