//! Asks Git about a checkout in such a way that nothing in there changes, and nothing from there runs.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, PoisonError},
};

use super::{away_from, is_in, real, repository};

/// Where programs of strangers may be at work, see [`strangers_are_in`].
static STRANGERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// From now on, programs can be at work in this real folder that are locked in there. If one of them puts other settings
/// there right after somebody has looked at these, Git would start what they name, and nobody would lock that in. So
/// nobody can do that any more while Git is [asked](reading).
pub fn strangers_are_in(folder: &Path) {
    let mut all = STRANGERS.lock().unwrap_or_else(PoisonError::into_inner);
    if !all.iter().any(|it| it == folder) {
        all.push(folder.into());
    }
}

/// Keep this until Git has ended.
#[derive(Debug, Default)]
pub struct Held(#[expect(dead_code, reason = "only its end matters")] Vec<fs::File>);

/// These would make it look somewhere else than in the folder.
const PLACES: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
];

/// Whether it's the real one. Every Mac has a `/usr/bin/git`. But as long as nobody has installed the tools for
/// developers, that only opens a window and asks for them.
pub fn is_real(git: &Command) -> bool {
    const TOOLS: [&str; 3] = [
        "/Library/Developer/CommandLineTools/usr/bin/git",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
        "/var/db/xcode_select_link",
    ];
    if !cfg!(target_os = "macos") || TOOLS.iter().any(|it| Path::new(it).exists()) {
        return true;
    }
    let mut own = git.get_envs().filter(|(name, _)| *name == "PATH");
    let path = match own.next() {
        Some((_, path)) => path.map(Into::into),
        None => env::var_os("PATH"),
    };
    let path = path.unwrap_or_default();
    let mut all = env::split_paths(&path).map(|folder| folder.join(git.get_program()));
    all.find(|it| it.is_file())
        .is_some_and(|first| first != *"/usr/bin/git")
}

/// Turns the bare program into one that only reads what's in this checkout. It takes no lock, asks nobody, and
/// contacts no other computer. `None` if that can't be promised for this repository, or if it isn't [real](is_real).
pub fn reading(mut git: Command, top: &Path) -> Option<(Command, Held)> {
    if !is_real(&git) {
        return None;
    }
    for name in PLACES {
        git.env_remove(name);
    }
    let all = STRANGERS.lock().unwrap_or_else(PoisonError::into_inner);
    let has_strangers = all.iter().any(|it| is_in(it, top) || is_in(top, it));
    drop(all);
    let held = match has_strangers {
        true => hold(&mut git, top)?,
        false => Held::default(),
    };
    if !can_be_asked(top) {
        return None;
    }
    git.envs([
        ("GIT_ALLOW_PROTOCOL", "none"),
        ("GIT_NO_LAZY_FETCH", "1"),
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ]);
    // If this one is damaged, it would tell something about another one further up.
    git.env("GIT_CEILING_DIRECTORIES", top.parent().unwrap_or(top));
    git.arg("-C").arg(top);
    // Without this, it can't see long paths on Windows, and only says so to people.
    git.args(["-c", "core.fsmonitor=false", "-c", "core.longpaths=true"]);
    Some((git, held))
}

/// Makes sure that Git gets the settings that somebody is going to look at, and no others.
#[cfg(windows)]
fn hold(git: &mut Command, top: &Path) -> Option<Held> {
    use std::{io::ErrorKind, os::windows::fs::OpenOptionsExt};

    const FILE_SHARE_READ: u32 = 1;
    let repository = repository(top)?;
    // As long as it's open like this, nobody can change it, and nobody can rename the folders above it.
    let open = |file: &Path| {
        let mut options = fs::OpenOptions::new();
        options.read(true).share_mode(FILE_SHARE_READ).open(file)
    };
    let common = open(&repository.common.join("config")).ok()?;
    let own = match open(&repository.own.join("config.worktree")) {
        Ok(own) => Some(own),
        // Somebody could make one, and then it would count.
        Err(problem) if problem.kind() == ErrorKind::NotFound => {
            let settings = fs::read(repository.common.join("config")).ok()?;
            let settings = String::from_utf8_lossy(&settings).to_lowercase();
            (!settings.contains("worktreeconfig")).then_some(None)?
        }
        Err(_) => return None,
    };
    // Otherwise, other files in there say where its settings are.
    git.env("GIT_DIR", &repository.own);
    git.env("GIT_COMMON_DIR", &repository.common);
    git.env("GIT_WORK_TREE", top);
    Some(Held([Some(common), own].into_iter().flatten().collect()))
}

/// Nobody is locked in here yet.
#[cfg(not(windows))]
fn hold(_: &mut Command, _: &Path) -> Option<Held> {
    Some(Held::default())
}

/// A repository can be from anyone, and its settings can name programs, or files on another computer. On
/// Windows, a look is enough to sign in there.
fn can_be_asked(top: &Path) -> bool {
    const LARGEST: u64 = 1 << 20;
    let Some(repository) = repository(top) else {
        return false;
    };
    // Git writes it down for a submodule. Otherwise, the files are somewhere else.
    let is_here = |place: &str| {
        let place = repository.own.join(place);
        away_from(top, &place).is_none() && real(&place).is_ok_and(|it| it == top)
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
    let leads_away = |file: &std::path::PathBuf| away_from(top, file).is_some();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with these settings, without Git.
    fn repository_with(settings: &str) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let git = folder.path().join(".git");
        fs::create_dir_all(git.join("refs")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(git.join("config"), settings).unwrap();
        folder
    }

    #[test]
    fn nothing_runs_that_a_repository_names() {
        let is_asked = |settings: &str| {
            let folder = repository_with(settings);
            let top = real(folder.path()).unwrap();
            reading(Command::new("git"), &top).is_some()
        };
        let usual = "[core]\n\trepositoryformatversion = 0\n\tbare = false\n[remote \"origin\"]\n\turl = \
                     https://example.com/a.git\n[branch \"main\"]\n\tremote = origin\n";
        assert!(is_asked(usual));
        for more in [
            "[include]\n\tpath = ../evil\n",
            "[filter \"x\"]\n\tclean = evil\n",
            "[core]\n\texcludesFile = //server/share/x\n",
            "[core]\n\tattributesFile = \\\\\\\\server\\\\share\\\\x\n",
            "[core]\n\tworktree = /somewhere/else\n",
            "[core]\n\tpager = a \\\n  b\n",
        ] {
            assert!(!is_asked(&format!("{usual}{more}")), "{more}");
        }
        let empty = tempfile::tempdir().unwrap();
        let top = real(empty.path()).unwrap();
        assert!(reading(Command::new("git"), &top).is_none(), "there's none");
    }

    /// Somebody looks at the settings, and only then Git does.
    #[cfg(windows)]
    #[test]
    fn strangers_cant_change_settings_in_between() {
        let folder = repository_with("[core]\n\trepositoryformatversion = 0\n");
        let top = real(folder.path()).unwrap();
        let own = top.join(".git");
        let evil =
            "[core]\n\trepositoryformatversion = 0\n[filter \"x\"]\n\tclean = echo x> ran.txt\n";
        // Each time it's a new name, because Git asks a filter only once for the same content.
        let asks = |mut git: Command, text: &str| {
            fs::write(top.join("a.txt"), text).unwrap();
            let asked = git.args(["status", "--porcelain"]).output().unwrap();
            assert!(
                asked.status.success(),
                "{}",
                String::from_utf8_lossy(&asked.stderr)
            );
            fs::remove_file(top.join("ran.txt")).is_ok()
        };
        let own_git = |arguments: &[&str]| {
            let mut git = Command::new("git");
            let done = git.arg("-C").arg(&top).args(arguments).output().unwrap();
            assert!(
                done.status.success(),
                "{}",
                String::from_utf8_lossy(&done.stderr)
            );
        };
        fs::write(top.join("a.txt"), "a").unwrap();
        own_git(&["init", "-q"]);
        own_git(&["add", "a.txt"]);
        fs::write(top.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        let other = top.join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("config"), evil).unwrap();
        for name in ["objects", "refs"] {
            let mut link = Command::new("cmd");
            let link = link.args(["/d", "/c", "mklink", "/j"]);
            let made = link
                .args([other.join(name), own.join(name)])
                .output()
                .unwrap();
            assert!(made.status.success());
        }

        // That's how it is if nobody takes care.
        let (git, _held) = reading(Command::new("git"), &top).unwrap();
        fs::write(own.join("commondir"), "../other\n").unwrap();
        assert!(asks(git, "b"));
        fs::remove_file(own.join("commondir")).unwrap();

        strangers_are_in(&top);
        let (git, held) = reading(Command::new("git"), &top).unwrap();
        assert!(fs::write(own.join("config"), evil).is_err());
        assert!(fs::rename(other.join("config"), own.join("config")).is_err());
        assert!(fs::rename(&own, top.join("away")).is_err());
        fs::write(own.join("commondir"), "../other\n").unwrap();
        assert!(!asks(git, "c"));
        fs::remove_file(own.join("commondir")).unwrap();
        drop(held);
        fs::write(own.join("config"), evil).unwrap();
        assert!(reading(Command::new("git"), &top).is_none());
    }

    #[test]
    fn variables_of_the_host_lead_nowhere_else() {
        let folder = repository_with("");
        let top = real(folder.path()).unwrap();
        // One of its own is always real.
        fs::write(folder.path().join("git"), "").unwrap();
        let mut git = Command::new("git");
        git.env("GIT_DIR", "/elsewhere").env("PATH", folder.path());
        let (git, _) = reading(git, &top).unwrap();
        let value = |name: &str| {
            let mut all = git.get_envs();
            all.find(|(it, _)| *it == name).and_then(|(_, value)| value)
        };
        assert_eq!(value("GIT_DIR"), None);
        assert_eq!(value("PATH"), Some(folder.path().as_ref()));
        assert_eq!(value("GIT_OPTIONAL_LOCKS"), Some("0".as_ref()));
    }
}
