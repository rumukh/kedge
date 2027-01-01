//! Asks git what it doesn't have.

use std::{
    fs,
    io::Read,
    path::{MAIN_SEPARATOR_STR, Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

use sepulkit_paths as paths;

/// These would make it look somewhere else than in the folder.
const PLACES: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
];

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
    mut git: Command,
    top: &Path,
    wanted: &[PathBuf],
    until: Instant,
) -> Option<Vec<Change>> {
    if !can_be_asked(top) {
        return None;
    }
    for name in PLACES {
        git.env_remove(name);
    }
    git.envs([
        ("GIT_ALLOW_PROTOCOL", "none"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_OPTIONAL_LOCKS", "0"),
    ]);
    // If this one is damaged, it would tell something about another one further up.
    git.env("GIT_CEILING_DIRECTORIES", top.parent().unwrap_or(top));
    git.arg("-C").arg(top);
    // Without this, it can't see long paths on Windows, and only says so to people.
    git.args(["-c", "core.fsmonitor=false", "-c", "core.longpaths=true"]);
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

/// A repository can be from anyone, and its settings can name programs, or files on another computer. On
/// Windows, a look is enough to sign in there.
fn can_be_asked(top: &Path) -> bool {
    const LARGEST: u64 = 1 << 20;
    let Some(repository) = paths::repository(top) else {
        return false;
    };
    // Git writes it down for a submodule. Otherwise, the files are somewhere else.
    let is_here = |place: &str| {
        let place = repository.own.join(place);
        paths::away_from(top, &place).is_none() && paths::real(&place).is_ok_and(|it| it == top)
    };
    let is_harmless = |line: &str| {
        // Quotes can be anywhere in a value, and a section anywhere before it.
        let line = line.replace('"', "");
        let (name, value) = line.split_once('=').unwrap_or((&line, ""));
        let (name, value) = (name.trim().to_lowercase(), value.trim());
        let leads_away = |it: &str| it.starts_with(['/', '\\']) && it[1..].starts_with(['/', '\\']);
        let has_more = name.contains("[include") || name.contains("[filter");
        // With `\`, it goes on in the next line.
        let is_strange = has_more || leads_away(&name) || leads_away(value) || line.ends_with('\\');
        !is_strange && (!name.ends_with("worktree") || is_here(value))
    };
    let files = [
        repository.common.join("config"),
        repository.own.join("config.worktree"),
        repository.common.join("objects/info/alternates"),
    ];
    // It also opens these. A link in there can lead anywhere.
    let others = ["HEAD", "index", "refs", "info/exclude", "info/attributes"];
    let others = others.map(|name| [repository.own.join(name), repository.common.join(name)]);
    let leads_away = |file: &PathBuf| paths::away_from(top, file).is_some();
    if files.iter().chain(others.as_flattened()).any(leads_away) {
        return false;
    }
    files.iter().all(|file| {
        let Ok(about) = fs::symlink_metadata(file) else {
            return true;
        };
        let text = || fs::read(file).ok();
        about.is_file()
            && about.len() <= LARGEST
            && text().is_some_and(|it| String::from_utf8_lossy(&it).lines().all(is_harmless))
    })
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
