//! Asks git what it doesn't have.

use std::{
    io::Read,
    path::{MAIN_SEPARATOR_STR, Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

use sepulkit_paths as paths;

/// Longer arguments don't fit into a command on Windows.
const LONGEST: usize = 20_000;

/// A file or a folder in a checkout that isn't in the last commit as it is now.
#[derive(Debug)]
pub struct Change {
    /// As it's in git's list. The disk can have it with another case.
    pub path: PathBuf,
    /// Then everything in it is new.
    pub is_folder: bool,
    pub is_ignored: bool,
}

/// What's different at some paths in a checkout, the changed files first. It can also be more than that. `None`
/// if git can't tell.
pub fn changes(
    git: Command,
    top: &Path,
    wanted: &[PathBuf],
    until: Instant,
) -> Option<Vec<Change>> {
    let (mut git, _held) = paths::git::reading(git, top)?;
    git.args([
        "status",
        "--porcelain",
        "-z",
        "--ignored",
        "--untracked-files=normal",
    ]);
    // Otherwise, it would look into other repositories with their settings.
    git.args(["--no-renames", "--ignore-submodules=all"]);
    let name = |path: &PathBuf| {
        let name = path.strip_prefix(top).ok()?.to_str()?;
        // Windows and macOS don't care about upper and lower case, but git does.
        Some(format!(":(top,icase,literal){}", with_slashes(name)))
    };
    let names = wanted.iter().map(name).collect::<Option<Vec<_>>>()?;
    let is_short = names.iter().map(|name| name.len() + 3).sum::<usize>() < LONGEST;
    if is_short && !wanted.iter().any(|path| path == top) {
        git.arg("--").args(names);
    }
    let answer = answer(git, until)?;
    let lines = answer.split(|byte| *byte == 0).filter(|it| !it.is_empty());
    lines
        .map(|line| {
            let line = str::from_utf8(line).ok()?;
            let name = line.get(3..)?;
            Some(Change {
                path: top.join(name.trim_end_matches('/').replace('/', MAIN_SEPARATOR_STR)),
                is_folder: name.ends_with('/'),
                is_ignored: line.starts_with("!!"),
            })
        })
        .collect()
}

fn with_slashes(name: &str) -> String {
    match cfg!(windows) {
        true => name.replace('\\', "/"),
        false => name.into(),
    }
}

/// What a program prints, if it does so in time and has no complaints.
fn answer(mut program: Command, until: Instant) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        program.creation_flags(CREATE_NO_WINDOW);
    }
    program.stdin(Stdio::null()).stderr(Stdio::null());
    let mut child = program.stdout(Stdio::piped()).spawn().ok()?;
    let mut output = child.stdout.take()?;
    let (sender, answer) = mpsc::channel();
    let read = move || {
        let mut text = Vec::new();
        let read = output.read_to_end(&mut text);
        let _ = sender.send(read.map(|_| text));
    };
    let reads = thread::Builder::new().name("git".into()).spawn(read);
    let left = until.saturating_duration_since(Instant::now());
    let text = reads
        .ok()
        .and_then(|_| answer.recv_timeout(left).ok()?.ok());
    if text.is_none() {
        let _ = child.kill();
    }
    child.wait().ok().filter(|it| it.success()).and(text)
}
