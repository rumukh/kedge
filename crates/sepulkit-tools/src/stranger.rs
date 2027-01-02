//! What commands get in a folder that the user doesn't trust. They're in a [`Lock`](crate::Lock) there.
//!
//! - **They can change the folder,** and have temporary files and caches of their own. In the shared ones, they could
//!   leave something that the user's own projects run later.
//! - **They can read the tools.** In the home folder, only known places count, because somebody may have scripts of
//!   their own in `PATH`, with anything in them.
//! - **They see all names on the drive,** but not what's in the files. PowerShell and Java ask for the names in each
//!   folder above a file, and there's no way to allow that and nothing else.
//! - **They only get the variables that they need.** Many people have keys in theirs.
//! - **Where they can write, nobody else trusts a path.** In developer mode, they can turn whatever is in there into a
//!   link to anything else.
//!
//! Whoever may read a folder can read everything below it, and that also goes for a whole drive. So a folder that has
//! something else in it is never open. If a tool can't be found because of that, the agent hears it, and can ask.

use std::{
    env,
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf, Prefix},
    time::{Duration, SystemTime},
};

use sha2::{Digest, Sha256};

use crate::{
    files, paths,
    process::{NoLock, Rights, Variables, is_from_store},
};

pub mod powershell;
#[cfg(test)]
mod tests;

/// Everything in these belongs to programs, and everybody on this computer may read it.
const SHARED: [&str; 4] = [
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "SystemRoot",
];

/// Where tools are in places that also have something private. There are no keys in these.
const TOOLS: [(&str, &[&str]); 4] = [
    (
        "ProgramData",
        &[
            "Anaconda3",
            "Git",
            r"Microsoft\VisualStudio",
            "NuGet",
            "chocolatey",
            "miniconda3",
            "miniforge3",
            r"scoop\apps",
            r"scoop\shims",
        ],
    ),
    (
        "USERPROFILE",
        &[
            r".bun\bin",
            r".cargo\bin",
            r".deno\bin",
            r".dotnet\tools",
            ".jdks",
            r".local\bin\uv.exe",
            r".local\bin\uvx.exe",
            r".pyenv\pyenv-win",
            ".rustup",
            "anaconda3",
            r"go\bin",
            "miniconda3",
            "miniforge3",
            r"scoop\apps",
            r"scoop\shims",
        ],
    ),
    (
        "LOCALAPPDATA",
        &[
            r"Android\Sdk",
            "fnm_multishells",
            r"Microsoft\WinGet\Links",
            r"Microsoft\WinGet\Packages",
            r"Microsoft\dotnet",
            "Programs",
            "Python",
            "Volta",
        ],
    ),
    ("APPDATA", &["fnm", "npm", "nvm", r"uv\python"]),
];

/// These say where a tool is that's somewhere else.
const HOMES: [&str; 15] = [
    "ANDROID_HOME",
    "ANDROID_SDK_ROOT",
    "CUDA_PATH",
    "GOROOT",
    "GRADLE_HOME",
    "JAVA_HOME",
    "JDK_HOME",
    "M2_HOME",
    "MAVEN_HOME",
    "NVM_HOME",
    "NVM_SYMLINK",
    "RUSTUP_HOME",
    "VCPKG_ROOT",
    "VOLTA_HOME",
    "VULKAN_SDK",
];

/// If one of these is in a folder called `bin`, the rest of it is next to that folder.
const WITH_MORE: [&str; 12] = [
    "clang.exe",
    "dart.exe",
    "erl.exe",
    "gcc.exe",
    "go.exe",
    "gradle.bat",
    "java.exe",
    "kotlinc.bat",
    "mvn.cmd",
    "perl.exe",
    "ruby.exe",
    "swift.exe",
];

/// Programs need these, and nobody has a key in them. Others only count if they lead to something that's open anyway.
const PLAIN: [&str; 16] = [
    "AI_AGENT",
    "ALLUSERSPROFILE",
    "GIT_TERMINAL_PROMPT",
    "LANG",
    "LC_ALL",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "ProgramData",
    "SystemDrive",
    "TZ",
    "USERNAME",
];

pub fn is_plain(name: &str) -> bool {
    PLAIN.iter().any(|it| name.eq_ignore_ascii_case(it))
}

/// Where programs put what they download and build, in the project's own folder.
const OWN: [(&str, &str); 16] = [
    ("ANDROID_USER_HOME", "android"),
    ("APPDATA", r"home\AppData\Roaming"),
    ("CARGO_HOME", "cargo"),
    ("DOTNET_CLI_HOME", "dotnet"),
    ("GOCACHE", "go-build"),
    ("GOPATH", "go"),
    ("GRADLE_USER_HOME", "gradle"),
    ("HOME", "home"),
    ("LOCALAPPDATA", r"home\AppData\Local"),
    ("NUGET_PACKAGES", "nuget"),
    // It asks Windows for a folder otherwise, and the one that it gets makes it slow.
    ("PIP_CACHE_DIR", "pip"),
    ("TEMP", TEMPORARY),
    ("TMP", TEMPORARY),
    ("USERPROFILE", "home"),
    ("UV_CACHE_DIR", "uv"),
    ("npm_config_cache", "npm"),
];

const TEMPORARY: &str = "temp";

/// The variable with the file in which PowerShell remembers the commands of all modules. Without that, it looks through
/// all of them whenever it doesn't know a command, and that can take many seconds. It only saves what it has found after
/// ten seconds, and most of ours have ended by then. So strangers start with a copy of what the user has.
const MODULES: &str = "PSModuleAnalysisCachePath";

/// How long the caches of a project stay that nobody uses any more.
const KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);

pub struct Stranger {
    rights: Rights,
    pub variables: Variables,
    /// Where its temporary files are.
    pub temporary: PathBuf,
}

impl Stranger {
    /// `own` is what [`own_folder`] says, `more` are other folders that it may read, and `usual` are the variables that
    /// commands get elsewhere. The project has to be real. If it's a worktree, `is_from_trusted` says whether the user
    /// trusts its repository.
    ///
    /// Fails if a lock would be worth nothing, because the home folder or something like it is in the project.
    pub fn new(
        project: &Path,
        is_from_trusted: bool,
        own: &Path,
        more: &[PathBuf],
        usual: &Variables,
    ) -> Result<Self, NoLock> {
        let folder = |name: &str| on_a_drive(Path::new(usual.get(name)?));
        let home = folder("USERPROFILE").ok_or_else(|| refused("the home folder isn't known"))?;
        let mut open = Open {
            closed: [project, own, &home],
            all: SHARED.into_iter().filter_map(folder).collect(),
        };
        let others = [Some(home.clone()), folder("ProgramData")];
        let mut others = open.all.iter().chain(others.iter().flatten());
        if project.parent().is_none()
            || others.any(|it| paths::is_in(it, project))
            || paths::is_in(own, project)
        {
            return Err(refused("too much is in this folder"));
        }
        let path = open.add_tools(more, usual);
        let path = env::join_paths(path).map_err(|problem| refused(&problem.to_string()))?;
        let mut variables = open.variables(usual);
        variables.set("PATH", path);
        let modules = own.join("modules");
        // Later, it could be a link.
        if !own.exists()
            && let Some(known) = modules_of(usual)
        {
            fs::create_dir_all(own).map_err(NoLock::Refused)?;
            // It isn't necessary.
            let _ = fs::copy(known, &modules);
        }
        variables.set(MODULES, modules);
        for (name, place) in OWN {
            let place = own.join(place);
            files::create_folders(&place).map_err(NoLock::Refused)?;
            variables.set(name, place);
        }
        let java = format!("-Duser.home={}", own.join("home").display());
        let java = match java.contains(' ') {
            true => format!("\"{java}\""),
            false => java,
        };
        variables.set("MAVEN_OPTS", java);
        // It can't send anything in there, and breaks because of that.
        variables.set("DOTNET_CLI_TELEMETRY_OPTOUT", "1");
        // Git would open a window to sign in.
        variables.set("GCM_INTERACTIVE", "never");
        let mark = project.as_os_str().as_encoded_bytes();
        fs::write(mark_of(own), mark).map_err(NoLock::Refused)?;

        let (mut change, mut read) = ([project, own].map(Path::to_owned).to_vec(), open.all);
        if !is_from_trusted && let Some((common, own)) = repository_of(project) {
            // Other worktrees share the first one. A hook that somebody puts there would run for them, too.
            read.push(common);
            change.push(own);
        }
        let mut names = [project, own].map(|it| it.ancestors().last().unwrap_or(it).to_owned());
        names.sort();
        // Settings of `npm` are in there, and they can have a key in them.
        let keys = Path::new(usual.get("APPDATA").unwrap_or_default()).join(r"npm\etc");
        let rights = Rights {
            change,
            read,
            names: names[usize::from(names[0] == names[1])..].to_vec(),
            deny: on_a_drive(&keys).into_iter().collect(),
            internet: false,
        };
        Ok(Self {
            rights,
            variables,
            temporary: own.join(TEMPORARY),
        })
    }

    /// The program that runs its commands. They also find it by its name.
    pub fn add_shell(&mut self, program: &Path) {
        let Some(folder) = program.parent() else {
            return;
        };
        if !self.rights.read.iter().any(|it| paths::is_in(folder, it)) {
            self.rights.read.push(folder.to_owned());
        }
        let path = self.variables.get("PATH").unwrap_or_default();
        let path = env::split_paths(path).chain([folder.to_owned()]);
        if let Ok(path) = env::join_paths(path) {
            self.variables.set("PATH", path);
        }
    }

    pub fn rights(&self, internet: bool) -> Rights {
        Rights {
            internet,
            ..self.rights.clone()
        }
    }
}

/// The places that they may read.
struct Open<'a> {
    /// The project, its own folder and the home folder. Nothing may be open that has one of these in it.
    closed: [&'a Path; 3],
    all: Vec<PathBuf>,
}

impl Open<'_> {
    /// Returns where commands look for programs.
    fn add_tools(&mut self, more: &[PathBuf], usual: &Variables) -> Vec<PathBuf> {
        let [project, _, home] = self.closed;
        let places = TOOLS.iter().flat_map(|(base, names)| {
            let base = Path::new(usual.get(base).unwrap_or_default());
            names.iter().map(|name| base.join(name))
        });
        for place in places
            .chain(more.iter().cloned())
            .filter_map(|it| on_a_drive(&it))
        {
            self.add(place);
        }
        let path = env::split_paths(usual.get("PATH").unwrap_or_default());
        let path = path.filter(|folder| !is_from_store(folder.as_os_str()));
        let mut path: Vec<_> = path.filter_map(|folder| on_a_drive(&folder)).collect();
        // `sepulkit` can't reach its host from there. Before this, one of them could be on a computer that doesn't answer.
        path.retain(|folder| !folder.join("sepulkit.exe").exists());
        let homes = HOMES
            .into_iter()
            .filter_map(|name| on_a_drive(Path::new(usual.get(name)?)));
        let places = homes.chain(path.iter().flat_map(|it| [with_more(it), it.clone()]));
        for place in places.filter(|it| !paths::is_in(it, home)) {
            // Somebody may have put the folder with all of their projects into `PATH`.
            if !self.has(&place) && !has_projects(&place) {
                self.add(place);
            }
        }
        path.retain(|folder| self.has(folder) || paths::is_in(folder, project));
        path
    }

    fn variables(&self, usual: &Variables) -> Variables {
        let is_fine = |(name, value): &(&OsStr, &OsStr)| {
            let leads_to = || on_a_drive(Path::new(value));
            name.to_str().is_some_and(is_plain) || leads_to().is_some_and(|it| self.has(&it))
        };
        let mut variables: Variables = usual.iter().filter(is_fine).collect();
        // They don't find it by themselves any more, because the home folder is another one.
        for (name, base, place) in [
            ("RUSTUP_HOME", "USERPROFILE", ".rustup"),
            ("VOLTA_HOME", "LOCALAPPDATA", "Volta"),
        ] {
            let place = Path::new(usual.get(base).unwrap_or_default()).join(place);
            if variables.get(name).is_none()
                && let Some(place) = on_a_drive(&place)
            {
                variables.set(name, place);
            }
        }
        variables
    }

    fn has(&self, place: &Path) -> bool {
        self.all.iter().any(|it| paths::is_in(place, it))
    }

    fn add(&mut self, place: PathBuf) {
        let [project, ..] = self.closed;
        let has_others = self.closed.iter().any(|it| paths::is_in(it, &place));
        let is_drive = place.parent().is_none();
        if !is_drive && !has_others && !paths::is_in(&place, project) && !self.has(&place) {
            self.all.push(place);
        }
    }
}

fn refused(problem: &str) -> NoLock {
    NoLock::Refused(io::Error::other(problem.to_owned()))
}

/// Where this really is, if it's there and on a drive of this computer.
pub fn on_a_drive(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || paths::other_computer(path, &[]).is_some() {
        return None;
    }
    let real = paths::real(path).ok()?;
    let first = real.components().next();
    matches!(first, Some(Component::Prefix(it)) if matches!(it.kind(), Prefix::Disk(_)))
        .then_some(real)
}

/// What has to be open for the programs in this folder.
fn with_more(folder: &Path) -> PathBuf {
    let above = folder.parent().filter(|above| {
        let is_bin = folder
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("bin"));
        let has_one = || WITH_MORE.iter().any(|name| folder.join(name).is_file());
        is_bin && above.parent().is_some() && has_one()
    });
    above.unwrap_or(folder).to_owned()
}

fn has_projects(folder: &Path) -> bool {
    let mut all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.any(|it| it.path().join(".git").exists())
}

/// See [`MODULES`]. Each version of PowerShell has a file of its own. The largest one knows the most.
fn modules_of(usual: &Variables) -> Option<PathBuf> {
    if let Some(file) = usual.get(MODULES) {
        return on_a_drive(Path::new(file));
    }
    let local = on_a_drive(Path::new(usual.get("LOCALAPPDATA")?))?;
    let folders = [r"Microsoft\PowerShell", r"Microsoft\Windows\PowerShell"];
    let all = folders.iter().flat_map(|folder| {
        fs::read_dir(local.join(folder))
            .into_iter()
            .flatten()
            .flatten()
    });
    let all = all.filter(|it| {
        it.file_name()
            .to_string_lossy()
            .starts_with("ModuleAnalysisCache")
    });
    let largest = all.max_by_key(|it| it.metadata().map_or(0, |about| about.len()));
    largest.map(|it| it.path())
}

/// What a worktree shares with others, and what only this one has. `None` if the repository doesn't know it. Otherwise,
/// a stranger could name any other one.
fn repository_of(project: &Path) -> Option<(PathBuf, PathBuf)> {
    let repository = paths::repository(project).filter(|it| it.is_worktree)?;
    let common = on_a_drive(&repository.common)?;
    let is_known = paths::is_in_project(project, common.parent()?);
    is_known.then_some((common, on_a_drive(&repository.own)?))
}

/// Where a project has its own caches and temporary files. Everything that's in there gets a long path, and Windows
/// doesn't like these. So the name is short.
pub fn own_folder(all: &Path, project: &Path) -> PathBuf {
    let hash = Sha256::digest(project.to_string_lossy().to_lowercase());
    let name: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    all.join(name)
}

/// Has the path of the project in it. Its time says when it was last used.
fn mark_of(own: &Path) -> PathBuf {
    own.with_extension("txt")
}

/// See [`Stranger::temporary`].
pub fn temporary(all: &Path, project: &Path) -> PathBuf {
    own_folder(all, project).join(TEMPORARY)
}

/// Deletes the caches of projects that nobody has used for a while. It can take long.
pub fn clean(all: &Path, now: SystemTime, is_used: impl Fn(&Path) -> bool) {
    let is_old = |time: io::Result<SystemTime>| {
        time.is_ok_and(|time| now.duration_since(time).is_ok_and(|age| age > KEEP))
    };
    // The user can have moved Sepulkit's folder somewhere else, and left a link there.
    let real = paths::real(all).unwrap_or_else(|_| all.to_owned());
    for entry in fs::read_dir(all).into_iter().flatten().flatten() {
        // It may also be the mark of one.
        let name = Path::new(&entry.file_name()).with_extension("");
        let folder = all.join(&name);
        let mark = mark_of(&folder);
        let about = fs::metadata(&mark).or_else(|_| entry.metadata());
        if is_old(about.and_then(|about| about.modified())) && !is_used(&folder) {
            let _ = fs::remove_dir_all(&folder);
            // If something is left, the next try has to know it.
            if !folder.exists() {
                let _ = fs::remove_file(mark);
            }
            continue;
        }
        // Windows gives each lock a folder of its own in there, and some programs keep something in it.
        let locks = real.join(name).join(r"home\AppData\Local\Packages");
        // A stranger could have turned it into a link to the user's files.
        let Ok(_held) = paths::held::hold(&locks) else {
            continue;
        };
        for lock in fs::read_dir(&locks).into_iter().flatten().flatten() {
            if is_old(lock.metadata().and_then(|about| about.created())) {
                let _ = fs::remove_dir_all(lock.path());
            }
        }
    }
}
