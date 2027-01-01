//! Asks Git about a checkout in such a way that nothing in there changes, and nothing from there runs.

use std::{env, fs, path::Path, process::Command};

use super::{away_from, real, repository};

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
pub fn reading(mut git: Command, top: &Path) -> Option<Command> {
    if !is_real(&git) || !can_be_asked(top) {
        return None;
    }
    for name in PLACES {
        git.env_remove(name);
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
    Some(git)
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

    #[test]
    fn variables_of_the_host_lead_nowhere_else() {
        let folder = repository_with("");
        let top = real(folder.path()).unwrap();
        // One of its own is always real.
        fs::write(folder.path().join("git"), "").unwrap();
        let mut git = Command::new("git");
        git.env("GIT_DIR", "/elsewhere").env("PATH", folder.path());
        let git = reading(git, &top).unwrap();
        let value = |name: &str| {
            let mut all = git.get_envs();
            all.find(|(it, _)| *it == name).and_then(|(_, value)| value)
        };
        assert_eq!(value("GIT_DIR"), None);
        assert_eq!(value("PATH"), Some(folder.path().as_ref()));
        assert_eq!(value("GIT_OPTIONAL_LOCKS"), Some("0".as_ref()));
    }
}
