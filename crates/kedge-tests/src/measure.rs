//! What processes and folders need. For tests that want to know whether something grows.

use std::{collections::HashSet, fs, io, path::Path, time::Duration};

#[cfg(unix)]
#[path = "measure/unix.rs"]
mod list;
#[cfg_attr(target_os = "linux", path = "measure/linux.rs")]
#[cfg_attr(target_os = "macos", path = "measure/macos.rs")]
#[cfg_attr(windows, path = "measure/windows.rs")]
mod platform;
#[cfg(windows)]
use platform as list;

/// What a process has at the moment, and what it has used since its start.
#[derive(Clone, Copy, Debug, Default)]
pub struct Used {
    /// What it has allocated for itself, in bytes, whether or not that's in RAM.
    pub memory: u64,
    /// Files, sockets and everything else that's open. `None` if the process doesn't let others see
    /// that, such as the ones of extensions on Linux.
    pub handles: Option<u64>,
    pub threads: u64,
    /// How long it has really run.
    pub cpu: Duration,
    /// How many bytes it has written to the disk. On Windows, that includes pipes.
    pub written: Option<u64>,
}

/// Fails if there's no such process.
pub fn used(process: u32) -> io::Result<Used> {
    platform::used(process)
}

/// What the system has open for the windows of a program: pens, bitmaps, menus and so on. Only
/// Windows counts that.
pub fn window_parts(process: u32) -> Option<u64> {
    #[cfg(windows)]
    return platform::window_parts(process);
    #[cfg(not(windows))]
    {
        let _ = process;
        None
    }
}

#[derive(Clone, Debug)]
pub struct Process {
    pub id: u32,
    pub parent: u32,
    /// Without a folder and without `.exe`. Linux only knows the first 15 letters.
    pub name: String,
    /// It has ended, but its parent hasn't asked how. So the system has to keep it in the list.
    pub is_dead: bool,
    /// In some unit of the system, or zero if it's unknown.
    started: u64,
}

impl Process {
    /// Whether it still runs, according to a newer list.
    pub fn is_in(&self, all: &[Self]) -> bool {
        let is_it = |it: &Self| it.id == self.id && it.started == self.started && !it.is_dead;
        all.iter().any(is_it)
    }
}

/// All processes of the computer.
pub fn processes() -> io::Result<Vec<Process>> {
    list::processes()
}

/// Everything that this process has started, and what those have started and so on.
///
/// If one in between has ended, only Linux still knows where the others belong to, and only after
/// [`adopt_orphans`]. Elsewhere, look for their names.
pub fn started_by(process: u32, all: &[Process]) -> Vec<&Process> {
    let mut found: Vec<&Process> = Vec::new();
    let mut parents: Vec<(u32, u64)> = all
        .iter()
        .filter(|it| it.id == process)
        .map(|it| (it.id, it.started))
        .collect();
    let mut seen = HashSet::from([process]);
    while let Some((parent, started)) = parents.pop() {
        // Windows gives the numbers of processes to others later. Whoever is older than its parent
        // has another one, which is gone.
        let children = all
            .iter()
            .filter(|it| it.parent == parent && it.started >= started);
        for child in children {
            if seen.insert(child.id) {
                parents.push((child.id, child.started));
                found.push(child);
            }
        }
    }
    found
}

/// From now on, a process belongs to this one when its own parent has ended.
pub fn adopt_orphans() {
    #[cfg(target_os = "linux")]
    platform::adopt_orphans();
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Files {
    pub count: u64,
    pub bytes: u64,
}

/// Everything in a folder and below it, or a single file. Others may work with them meanwhile.
pub fn files(path: &Path) -> Files {
    let Ok(about) = fs::symlink_metadata(path) else {
        return Files::default();
    };
    if !about.is_dir() {
        return Files {
            count: 1,
            bytes: about.len(),
        };
    }
    let mut all = Files::default();
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        let more = files(&entry.path());
        all.count += more.count;
        all.bytes += more.bytes;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u32, parent: u32, started: u64) -> Process {
        Process {
            id,
            parent,
            name: id.to_string(),
            is_dead: false,
            started,
        }
    }

    #[test]
    fn a_family_has_no_strangers_in_it() {
        let all = [
            process(1, 0, 1),
            process(10, 1, 50),
            process(11, 10, 60),
            process(12, 11, 70),
            process(13, 10, 80),
            // Its parent had the number 11 before.
            process(14, 11, 20),
            process(15, 14, 30),
            // The system says that it's its own parent.
            process(0, 0, 0),
        ];
        let mut found: Vec<u32> = started_by(10, &all).iter().map(|it| it.id).collect();
        found.sort_unstable();
        assert_eq!(found, [11, 12, 13]);
        assert!(started_by(99, &all).is_empty());
    }

    #[test]
    fn files_are_counted_at_any_depth() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(files(&folder.path().join("nothing")), Files::default());
        fs::create_dir_all(folder.path().join("a/b")).unwrap();
        fs::write(folder.path().join("one"), "12345").unwrap();
        fs::write(folder.path().join("a/b/two"), "123").unwrap();
        let all = Files { count: 2, bytes: 8 };
        assert_eq!(files(folder.path()), all);
        let one = Files { count: 1, bytes: 5 };
        assert_eq!(files(&folder.path().join("one")), one);
    }
}
