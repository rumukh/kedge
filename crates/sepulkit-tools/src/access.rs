//! What the code of an extension can do with files and programs.
//!
//! The user has approved folders and programs by name, so this only has to keep to them. Apart from
//! that, it follows the same rules as the tools of agents: what counts is where a path really leads,
//! nobody changes Sepulkit's own settings, and a program ends together with everything it has started.

use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use ignore::overrides::OverrideBuilder;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::{
    AutomationCall, KnownAutomations, WorkCall,
    automations::STARTS_AGENTS,
    blocking,
    files::{self, explain},
    irreversible::{Found, Language, Situation, Start, in_time, read_settings, why_ask},
    paths,
    process::{End, Finished, Launch, Limit, Running, Stop, Variables, Watch, no_error_dialogs},
    shell::{LANGUAGE, OwnPrograms, variables},
    text::Encoding,
    trust::CurrentSettings,
};

mod kept;
pub use kept::{Kept, Over};

/// For a file, and for what a program writes. Code has to keep it in memory more than once.
const LARGEST: usize = 4 << 20;
const MOST_FILES: usize = 10_000;
const LONGEST_SEARCH: Duration = Duration::from_secs(10);

/// Lets extensions use files and programs.
#[derive(Clone)]
pub struct Access {
    own_settings: Arc<CurrentSettings>,
    /// Those that programs start with.
    variables: Arc<Variables>,
    automations: KnownAutomations,
}

/// The folders that an extension may use.
#[derive(Clone, Debug, Default)]
pub struct Reach {
    /// The one of the session. Relative paths start here, and everything in it can be read.
    pub folder: PathBuf,
    pub read: Vec<PathBuf>,
    /// These can be read, too.
    pub write: Vec<PathBuf>,
}

pub struct Program {
    /// Its name, without a path.
    pub name: String,
    pub arguments: Vec<String>,
    /// Besides those that every program gets. They don't change which program it is.
    pub variables: Vec<(String, String)>,
    pub folder: PathBuf,
}

/// How a program has ended by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub exit_code: i32,
    pub output: String,
    pub errors: String,
}

impl Access {
    pub(crate) fn new(
        own_settings: Arc<CurrentSettings>,
        own_programs: &OwnPrograms,
        automations: KnownAutomations,
    ) -> Self {
        no_error_dialogs();
        Self {
            own_settings,
            variables: Arc::new(variables(own_programs)),
            automations,
        }
    }

    /// Fails if it isn't text.
    pub async fn read_file(
        &self,
        path: String,
        reach: Reach,
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let access = self.clone();
        blocking(cancel, move |_| {
            let target = access.target(&path, &reach, false)?;
            let explain = |problem| format!("{path}: {}", explain(problem));
            let (file, _) = files::open_target(&target).map_err(explain)?;
            let mut bytes = Vec::new();
            file.take(LARGEST as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(explain)?;
            if bytes.len() > LARGEST {
                let most = LARGEST >> 20;
                return Err(format!(
                    "{path}: it has more than {most} MB, and extensions can't read files like that"
                ));
            }
            let text = Encoding::of(&bytes).decode(bytes);
            let text = text.and_then(|text| String::from_utf8(text).ok());
            text.ok_or_else(|| format!("{path}: this isn't text"))
        })
        .await
    }

    /// Creates the file and its folders, or replaces all of its content.
    pub async fn write_file(
        &self,
        path: String,
        text: String,
        reach: Reach,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let access = self.clone();
        blocking(cancel, move |permit| {
            let target = access.target(&path, &reach, true)?;
            let changed = files::change(&target, &path, permit, |old| {
                let encoding = old.as_deref().map_or(Encoding::Utf8, Encoding::of);
                Ok((Some(encoding.encode(text.clone().into_bytes())), ()))
            });
            changed.map_err(|trouble| trouble.text)
        })
        .await
    }

    /// The files that fit a pattern such as `src/**/*.rs`, without those that Git ignores. They start
    /// in the same way as the pattern.
    pub async fn find_files(
        &self,
        pattern: String,
        reach: Reach,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, String> {
        let access = self.clone();
        let stopped = cancel.clone();
        blocking(cancel, move |_| access.find(&pattern, &reach, &stopped)).await
    }

    fn find(
        &self,
        pattern: &str,
        reach: &Reach,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, String> {
        let begun = Instant::now();
        let slashes = pattern.replace('\\', "/");
        let pattern = slashes.trim_start_matches("./");
        // Everything before the first part with something special in it is a folder.
        let special = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
        let start = pattern[..special].rfind('/').map_or(0, |at| at + 1);
        let (folder, rest) = pattern.split_at(start);
        let root = self.target(if start == 0 { "." } else { folder }, reach, false)?;

        let broken = |problem: ignore::Error| format!("{pattern}: {problem}");
        let mut wanted = OverrideBuilder::new(&root);
        // The slash makes it start at the folder and not anywhere below it.
        wanted.add(&format!("/{rest}")).map_err(broken)?;
        // Not as `overrides`, because then a file that fits would count although Git ignores it.
        let wanted = wanted.build().map_err(broken)?;
        let mut found = Vec::new();
        for entry in paths::walk(&root).build() {
            if cancel.is_cancelled() {
                return Err("The search was interrupted.".into());
            }
            if found.len() == MOST_FILES || begun.elapsed() > LONGEST_SEARCH {
                return Err(format!(
                    "{pattern}: this fits too many files, or there are too many to look through. A \
                     pattern that starts with a folder is faster."
                ));
            }
            // A folder that can't be read isn't a reason to find nothing at all.
            let Ok(entry) = entry else { continue };
            let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
            if !is_file || !wanted.matched(entry.path(), false).is_whitelist() {
                continue;
            }
            let Ok(inside) = entry.path().strip_prefix(&root) else {
                continue;
            };
            found.push(format!(
                "{folder}{}",
                inside.to_string_lossy().replace('\\', "/")
            ));
        }
        found.sort();
        Ok(found)
    }

    /// Where a path leads, if the extension may use it.
    fn target(&self, path: &str, reach: &Reach, is_change: bool) -> Result<PathBuf, String> {
        let absolute = paths::absolute(&reach.folder, path);
        let to_read = reach.read.iter().chain([&reach.folder]);
        let folders = to_read.filter(|_| !is_change).chain(&reach.write);
        let folders: Vec<_> = folders.map(PathBuf::as_path).collect();
        let real = folders.iter().filter_map(|it| paths::target(it).ok());
        let real: Vec<_> = real.collect();
        let does = if is_change { "write to" } else { "read" };
        // This has to come before anything that looks at the path.
        let known: Vec<_> = real.iter().map(PathBuf::as_path).chain(folders).collect();
        if paths::other_computer(&absolute, &known).is_some() {
            return Err(format!(
                "{path}: the extension may not {does} this, because it's on another computer. Its \
                 `needs.folders` say where it can."
            ));
        }
        let target = paths::target(&absolute);
        let target = target.map_err(|problem| format!("{path}: {}", explain(problem)))?;
        if !real.iter().any(|folder| paths::is_in(&target, folder)) {
            return Err(format!(
                "{path}: the extension may not {does} {}. Its `needs.folders` say where it can.",
                target.display()
            ));
        }
        if self.own_settings.get().contain(&target) {
            return Err(format!(
                "{path}: this belongs to Sepulkit, and extensions can't use it"
            ));
        }
        Ok(target)
    }

    /// Runs a program without a shell and waits for its end. Fails if it doesn't come to an end by
    /// itself.
    pub async fn run(
        &self,
        program: Program,
        input: String,
        limit: Duration,
        cancel: &CancellationToken,
    ) -> Result<Ended, String> {
        let name = program.name.clone();
        let path = self.path_of(&name)?;
        let failed = |problem: io::Error| format!("{name} wasn't started: {problem}");
        let stop = Arc::new(Stop::new().map_err(failed)?);
        let _guard = FireOnDrop(stop.clone());
        let (sender, mut result) = oneshot::channel();
        let theirs = stop.clone();
        let variables = self.variables_for(&program);
        // As for commands of the shell, a thread of its own keeps the time limit in any case.
        thread::Builder::new()
            .name("program".into())
            .spawn(move || {
                let ran = run(
                    &program,
                    &path,
                    &variables,
                    input.as_bytes(),
                    limit,
                    &theirs,
                );
                let _ = sender.send(ran);
            })
            .map_err(failed)?;
        let result = tokio::select! {
            result = &mut result => result,
            () = cancel.cancelled() => {
                stop.fire();
                result.await
            }
        };
        result.unwrap_or_else(|_| Err(format!("Sepulkit failed while it ran {name}.")))
    }

    /// Why the user has to be asked before this runs, for example because it can't be undone. `None` if it
    /// can just run. The input counts, too: some programs take commands from there. And so do its variables.
    pub fn why_ask(&self, program: &Program, input: &str) -> Option<String> {
        let variables = program.variables.iter();
        // In front of the program, only something like this is a variable.
        if let Some((name, _)) = variables.clone().find(|(name, _)| !is_variable(name)) {
            return Some(format!("{} isn't the name of a variable.", quote(name)));
        }
        let variables = variables.map(|(name, value)| format!("{name}={}", quote(value)));
        let words = [&program.name].into_iter().chain(&program.arguments);
        let mut command: Vec<_> = variables.chain(words.map(|word| quote(word))).collect();
        if !input.is_empty() {
            command.extend(["<<<".into(), quote(input)]);
        }
        let (access, folder, command) = (self.clone(), program.folder.clone(), command.join(" "));
        // It's only about the words, and bash has the simplest way to write them.
        in_time(move || access.check(Language::Bash, &command, &folder, false)).unwrap_or_else(Some)
    }

    /// `is_look` stands for a command that the host runs again and again.
    fn check(
        &self,
        language: Language,
        command: &str,
        folder: &Path,
        is_look: bool,
    ) -> Option<String> {
        let project = paths::real(folder).unwrap_or_else(|_| folder.into());
        let variable = |name: &str| self.variables.get(name)?.to_str().map(Into::into);
        why_ask(
            command,
            &Situation {
                language,
                project: &project,
                session: &project,
                scratch: None,
                folder: &project,
                variable: &variable,
                start: &Start::of(&variable),
                own_settings: &self.own_settings.get(),
                look: &|path| Found::from(&project, path),
                read: &|path| read_settings(&project, path),
                automation: &|folder, is_remote, arguments, before| {
                    let call = AutomationCall {
                        session: None,
                        session_folder: &project,
                        folder,
                        is_remote,
                        arguments,
                        before,
                    };
                    // The host runs that one in the shell.
                    self.automations.why_ask(&call, |command, folder| {
                        self.check(LANGUAGE, command, folder, true)
                    })
                },
                work: &|is_remote, arguments, input| match is_look {
                    true => Some(STARTS_AGENTS.into()),
                    false => self.automations.why_ask_for_work(&WorkCall {
                        session: None,
                        is_remote,
                        arguments,
                        input,
                    }),
                },
            },
        )
    }

    /// Whether there's a program with this name.
    pub fn has_program(&self, name: &str) -> bool {
        find_program(name, &self.variables).is_some()
    }

    fn path_of(&self, program: &str) -> Result<PathBuf, String> {
        let found = find_program(program, &self.variables);
        found.ok_or_else(|| format!("There's no program called {program} on this computer."))
    }

    fn variables_for(&self, program: &Program) -> Variables {
        let mut variables = Variables::clone(&self.variables);
        for (name, value) in &program.variables {
            variables.set(name, value);
        }
        variables
    }
}

/// Whoever doesn't wait for a program any more doesn't want it any more either.
pub struct FireOnDrop(pub Arc<Stop>);

impl Drop for FireOnDrop {
    fn drop(&mut self) {
        self.0.fire();
    }
}

fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn is_variable(name: &str) -> bool {
    let is_fine = |char: char| char.is_ascii_alphanumeric() || char == '_';
    name.starts_with(|char: char| is_fine(char) && !char.is_ascii_digit())
        && name.chars().all(is_fine)
}

/// Starts it without a shell.
fn start(program: &Program, path: &Path, variables: &Variables) -> io::Result<Running> {
    Running::start(&Launch {
        is_plain: true,
        program: path.as_os_str(),
        arguments: &|_| program.arguments.iter().map(Into::into).collect(),
        folder: &program.folder,
        variables,
        lock: None,
    })
}

/// Looks after a program from [`start`] until its end. `input` is what it can read from the beginning.
fn follow(running: Running, input: &[u8], watch: Watch) -> io::Result<Finished> {
    #[cfg(windows)]
    let outcome = {
        // It has no shell around it that would have to begin first, and its errors say nothing about that.
        let progress = |_: &[u8]| crate::process::Progress::Starting;
        running.finish(input, Duration::ZERO, progress, watch)?
    };
    #[cfg(unix)]
    let outcome = running.finish(input, watch)?;
    outcome.finished()
}

fn run(
    program: &Program,
    path: &Path,
    variables: &Variables,
    input: &[u8],
    limit: Duration,
    stop: &Stop,
) -> Result<Ended, String> {
    let name = &program.name;
    let mut output = Vec::new();
    let mut is_too_long = false;
    let running = start(program, path, variables);
    let mut take = |bytes: Option<&[u8]>| {
        let bytes = bytes.unwrap_or_default();
        if output.len() + bytes.len() > LARGEST {
            is_too_long = true;
            stop.fire();
        } else {
            output.extend_from_slice(bytes);
        }
    };
    let watch = Watch {
        limit: &Limit::new(Some(limit)),
        goes_on: None,
        stop,
        output: &mut take,
        effort: &|_, _| {},
        interests: None,
        talk: None,
        stays: None,
    };
    let finished = running.and_then(|running| follow(running, input, watch));
    let finished = finished.map_err(|problem| format!("{name} wasn't started: {problem}"))?;
    if is_too_long || finished.notes.len() > LARGEST {
        return Err(format!(
            "{name} was stopped, because it writes more than {} MB. Use arguments that make it say \
             less.",
            LARGEST >> 20
        ));
    }
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match finished.end {
        End::Exited(exit_code) => Ok(Ended {
            exit_code,
            output: text(&output),
            errors: text(&finished.notes),
        }),
        End::TimedOut => Err(format!(
            "{name} was stopped, because it took longer than {} s.",
            limit.as_secs_f64()
        )),
        End::Stopped => Err(format!("{name} was stopped.")),
    }
}

/// Only looks into the folders for programs, and never into the one of the session: a project could
/// have a `git.exe` of its own.
fn find_program(name: &str, variables: &Variables) -> Option<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\', ':']) {
        return None;
    }
    let endings = match cfg!(windows) {
        true => variables.get("PATHEXT").and_then(|it| it.to_str()),
        false => Some(""),
    };
    let endings: Vec<&str> = endings
        .unwrap_or(".COM;.EXE;.BAT;.CMD")
        .split(';')
        .collect();
    let has_ending = |ending: &&str| {
        let start = name.len().checked_sub(ending.len());
        let end = start.and_then(|start| name.get(start..));
        !ending.is_empty() && end.is_some_and(|end| end.eq_ignore_ascii_case(ending))
    };
    let names: Vec<String> = match endings.iter().any(has_ending) {
        true => vec![name.to_owned()],
        false => endings
            .iter()
            .map(|ending| format!("{name}{ending}"))
            .collect(),
    };
    let path = variables.get("PATH").unwrap_or_default();
    env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .find(|program| is_program(program))
}

#[cfg(windows)]
fn is_program(path: &Path) -> bool {
    // What the Store puts into the path isn't a normal file. Looking at what's behind it fails.
    fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.is_dir())
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let is_one =
        |metadata: fs::Metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0;
    fs::metadata(path).is_ok_and(is_one)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder {
        folder: tempfile::TempDir,
        access: Access,
        cancel: CancellationToken,
    }

    impl Folder {
        fn new(own_settings: &[&str]) -> Self {
            let folder = tempfile::tempdir().unwrap();
            fs::create_dir(folder.path().join("project")).unwrap();
            let own = own_settings.iter().map(|name| folder.path().join(name));
            let own = Arc::new(CurrentSettings::new(own.collect()));
            Self {
                access: Access::new(own, &OwnPrograms::default(), KnownAutomations::default()),
                folder,
                cancel: CancellationToken::new(),
            }
        }

        fn write(&self, name: &str, content: impl AsRef<[u8]>) {
            let path = self.folder.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn reach(&self, read: &[&str], write: &[&str]) -> Reach {
            let folder = |name: &&str| self.folder.path().join(name);
            Reach {
                folder: self.folder.path().join("project"),
                read: read.iter().map(folder).collect(),
                write: write.iter().map(folder).collect(),
            }
        }

        async fn run(&self, name: &str, arguments: &[&str], input: &str) -> Result<Ended, String> {
            let program = Program {
                name: name.into(),
                arguments: arguments.iter().map(ToString::to_string).collect(),
                variables: Vec::new(),
                folder: self.folder.path().join("project"),
            };
            let limit = Duration::from_secs(20);
            let run = self.access.run(program, input.into(), limit, &self.cancel);
            run.await
        }
    }

    #[tokio::test]
    async fn only_approved_folders_can_be_used() {
        let it = Folder::new(&["notes/settings.json"]);
        it.write("project/a.txt", "a");
        it.write("notes/b.txt", "\u{feff}b");
        it.write("notes/settings.json", "{}");
        it.write("other/c.txt", "c");
        let outside = it.folder.path().join("notes/b.txt").display().to_string();
        let read = async |path: &str, reach: Reach| {
            it.access.read_file(path.into(), reach, &it.cancel).await
        };
        assert_eq!(read("a.txt", it.reach(&[], &[])).await.unwrap(), "a");
        assert_eq!(read("./x/../a.txt", it.reach(&[], &[])).await.unwrap(), "a");
        let problem = read(&outside, it.reach(&[], &[])).await.unwrap_err();
        assert!(problem.contains("may not read"), "{problem}");
        for reach in [it.reach(&["notes"], &[]), it.reach(&[], &["notes"])] {
            assert_eq!(read(&outside, reach.clone()).await.unwrap(), "b");
            assert_eq!(read("../notes/b.txt", reach.clone()).await.unwrap(), "b");
            assert!(read("../other/c.txt", reach.clone()).await.is_err());
            let problem = read("../notes/settings.json", reach).await.unwrap_err();
            assert!(problem.contains("belongs to Sepulkit"), "{problem}");
        }
        let problem = read("missing", it.reach(&[], &[])).await.unwrap_err();
        assert_eq!(problem, "missing: it doesn't exist");
        it.write("project/binary", [0, 1, 2, 0]);
        let problem = read("binary", it.reach(&[], &[])).await.unwrap_err();
        assert_eq!(problem, "binary: this isn't text");
        it.write("project/large", vec![b'a'; LARGEST + 1]);
        assert!(read("large", it.reach(&[], &[])).await.is_err());

        let write = async |path: &str, reach: Reach| {
            let text = "new".to_owned();
            it.access
                .write_file(path.into(), text, reach, &it.cancel)
                .await
        };
        assert!(
            write("a.txt", it.reach(&["project"], &["notes"]))
                .await
                .is_err()
        );
        write("new/a.txt", it.reach(&[], &["project"]))
            .await
            .unwrap();
        let reach = it.reach(&[], &["notes", "later"]);
        write("../notes/b.txt", reach.clone()).await.unwrap();
        write("../later/d/e.txt", reach.clone()).await.unwrap();
        assert!(write("../notes/settings.json", reach).await.is_err());
        let text = |name: &str| fs::read_to_string(it.folder.path().join(name)).unwrap();
        assert_eq!(text("project/new/a.txt"), "new");
        assert_eq!(text("notes/b.txt"), "\u{feff}new");
        assert_eq!(text("later/d/e.txt"), "new");
        assert_eq!(text("notes/settings.json"), "{}");
    }

    #[tokio::test]
    async fn a_link_leads_nowhere_new() {
        let it = Folder::new(&[]);
        it.write("other/c.txt", "c");
        crate::testing::link_folder(
            &it.folder.path().join("other"),
            &it.folder.path().join("project").join("link"),
        );
        let path = "link/c.txt".to_owned();
        let reach = it.reach(&[], &["project"]);
        let read = it.access.read_file(path.clone(), reach.clone(), &it.cancel);
        assert!(read.await.is_err());
        let write = it.access.write_file(path, "x".into(), reach, &it.cancel);
        assert!(write.await.is_err());
    }

    /// Windows would sign in there before Sepulkit can refuse anything.
    #[cfg(windows)]
    #[tokio::test]
    async fn nobody_contacts_another_computer() {
        let it = Folder::new(&[]);
        it.write("project/a.txt", "a");
        let reach = it.reach(&["notes"], &["project"]);
        let read = async |path: &str| {
            let read = it.access.read_file(path.into(), reach.clone(), &it.cancel);
            read.await
        };
        let is_refused = |problem: Result<String, String>| {
            let problem = problem.unwrap_err();
            assert!(problem.contains("on another computer"), "{problem}");
        };
        for path in [
            r"\\sepulkit.invalid\share\a.txt",
            "//sepulkit.invalid/share/a.txt",
            r"\\?\UNC\sepulkit.invalid\share\a.txt",
            r"\\sepulkit.invalid@SSL\share\a.txt",
            r"\\?\GLOBALROOT\Device\Mup\sepulkit.invalid\share\a.txt",
            r"\\.\pipe\sepulkit",
        ] {
            is_refused(read(path).await);
            let write = it
                .access
                .write_file(path.into(), "x".into(), reach.clone(), &it.cancel);
            is_refused(write.await.map(|()| String::new()));
            let find = format!("{}/*", path.replace('?', "."));
            let find = it.access.find_files(find, reach.clone(), &it.cancel);
            assert!(find.await.is_err());
        }

        // Without the right to make links, there's nothing more to see.
        let project = it.folder.path().join("project");
        let link = |name: &str, to: &str| std::os::windows::fs::symlink_dir(to, project.join(name));
        if link("away", r"\\sepulkit.invalid\share").is_err() {
            return;
        }
        link("further", "away").unwrap();
        link("circle", "circle").unwrap();
        link("here", ".").unwrap();
        for path in [
            "away/a.txt",
            "further/a.txt",
            "here/further/a.txt",
            "circle/a.txt",
        ] {
            is_refused(read(path).await);
        }
        assert_eq!(read("here/a.txt").await.unwrap(), "a");
        assert_eq!(read("away/../a.txt").await.unwrap(), "a");
    }

    #[tokio::test]
    async fn files_are_found_by_pattern() {
        let it = Folder::new(&[]);
        for name in [
            "project/src/a.rs",
            "project/src/deep/b.rs",
            "project/src/c.ts",
            "project/.github/ci.yml",
            "project/target/d.rs",
            "project/.git/e.rs",
            "project/main.rs",
            "notes/f.md",
        ] {
            it.write(name, "");
        }
        it.write("project/.gitignore", "/target\n");
        let find = async |pattern: &str, reach: Reach| {
            it.access
                .find_files(pattern.into(), reach, &it.cancel)
                .await
        };
        for (pattern, expected) in [
            ("src/*.rs", vec!["src/a.rs"]),
            ("**/*.rs", vec!["main.rs", "src/a.rs", "src/deep/b.rs"]),
            ("*.rs", vec!["main.rs"]),
            ("src/**", vec!["src/a.rs", "src/c.ts", "src/deep/b.rs"]),
            ("src/*.{rs,ts}", vec!["src/a.rs", "src/c.ts"]),
            ("./src\\?.ts", vec!["src/c.ts"]),
            ("main.rs", vec!["main.rs"]),
            (".github/*", vec![".github/ci.yml"]),
            ("target/*.rs", vec!["target/d.rs"]),
            ("nothing/*", vec![]),
        ] {
            let found = find(pattern, it.reach(&[], &[])).await;
            assert_eq!(
                found.as_deref(),
                Ok(&expected.iter().map(ToString::to_string).collect::<Vec<_>>()[..]),
                "{pattern}"
            );
        }
        assert!(find("../notes/*", it.reach(&[], &[])).await.is_err());
        let found = find("../notes/*", it.reach(&["notes"], &[])).await.unwrap();
        assert_eq!(found, ["../notes/f.md"]);
        assert!(find("src/{", it.reach(&[], &[])).await.is_err());
    }

    /// Something that every system has.
    fn shell(script: &'static str) -> (&'static str, [&'static str; 2]) {
        if cfg!(windows) {
            ("cmd", ["/c", script])
        } else {
            ("sh", ["-c", script])
        }
    }

    #[tokio::test]
    async fn a_program_gets_input_and_has_two_outputs() {
        let it = Folder::new(&[]);
        let (name, arguments) = shell("echo out&& echo err>&2&& exit 3");
        let ended = it.run(name, &arguments, "").await.unwrap();
        assert_eq!(
            (ended.exit_code, ended.output.trim(), ended.errors.trim()),
            (3, "out", "err")
        );

        // More than a pipe can hold.
        let input = "line\n".repeat(200_000);
        let sort = it.run("sort", &[], &input).await.unwrap();
        assert_eq!(sort.exit_code, 0, "{}", sort.errors);
        assert_eq!(sort.output.lines().count(), 200_000);

        let problem = it
            .run("sepulkit-no-such-program", &[], "")
            .await
            .unwrap_err();
        assert!(problem.contains("no program called"), "{problem}");
        // One in the project doesn't count.
        it.write("project/sepulkit-local.exe", "");
        it.write("project/sepulkit-local", "");
        assert!(!it.access.has_program("sepulkit-local"));
        assert!(!it.access.has_program("./sepulkit-local"));
        assert!(it.access.has_program(name));
    }

    /// Someone who has seen it work in a command would expect that.
    #[tokio::test]
    async fn what_sepulkit_brings_along_is_there_too() {
        let mut it = Folder::new(&[]);
        let own = it.folder.path().join("own");
        crate::testing::write_program(&own, "sepulkit-own", "echo own");
        assert!(!it.access.has_program("sepulkit-own"));
        it.access = Access::new(
            Arc::default(),
            &OwnPrograms::new([&own]),
            KnownAutomations::default(),
        );
        assert!(it.access.has_program("sepulkit-own"));
        let ended = it.run("sepulkit-own", &[], "").await.unwrap();
        assert_eq!(ended.output.trim(), "own");
    }

    #[tokio::test]
    async fn a_program_ends_when_it_has_to() {
        let it = Folder::new(&[]);
        let (name, arguments) = if cfg!(windows) {
            ("ping", vec!["-n", "60", "127.0.0.1"])
        } else {
            ("sleep", vec!["60"])
        };
        let begun = Instant::now();
        let run = async |limit| {
            let program = Program {
                name: name.into(),
                arguments: arguments.iter().map(ToString::to_string).collect(),
                variables: Vec::new(),
                folder: it.folder.path().into(),
            };
            let limit = Duration::from_secs_f64(limit);
            let run = it.access.run(program, String::new(), limit, &it.cancel);
            run.await.unwrap_err()
        };
        let problem = run(0.5).await;
        assert!(problem.contains("took longer than 0.5 s"), "{problem}");
        let cancel = it.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            cancel.cancel();
        });
        let problem = run(50.0).await;
        assert!(problem.ends_with("was stopped."), "{problem}");
        assert!(begun.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn a_program_that_writes_too_much_is_stopped() {
        let it = Folder::new(&[]);
        it.write("project/large", "a line\n".repeat(LARGEST / 5));
        let print = if cfg!(windows) { "type" } else { "cat" };
        let (name, mut arguments) = shell("");
        let script = format!("{print} large");
        arguments[1] = &script;
        let problem = it.run(name, &arguments, "").await.unwrap_err();
        assert!(problem.contains("writes more than 4 MB"), "{problem}");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_script_of_cmd_gets_its_arguments() {
        let it = Folder::new(&[]);
        it.write("with space/hello.cmd", "@echo [%1] [%2]\r\n");
        let variables = {
            let mut variables = variables(&OwnPrograms::default());
            variables.set("PATH", it.folder.path().join("with space").as_os_str());
            variables
        };
        let path = find_program("hello", &variables).unwrap();
        let program = Program {
            name: "hello".into(),
            arguments: vec!["a b".into(), "c&d|e".into()],
            variables: Vec::new(),
            folder: it.folder.path().into(),
        };
        let running = start(&program, &path, &variables).unwrap();
        let mut output = Vec::new();
        let limit = Duration::from_secs(20);
        let watch = Watch {
            limit: &Limit::new(Some(limit)),
            goes_on: None,
            stop: &Stop::new().unwrap(),
            output: &mut |bytes| output.extend_from_slice(bytes.unwrap_or_default()),
            effort: &|_, _| {},
            interests: None,
            talk: None,
            stays: None,
        };
        let finished = follow(running, b"", watch).unwrap();
        let output = String::from_utf8_lossy(&output);
        assert_eq!(finished.end, End::Exited(0), "{output}");
        assert_eq!(output.trim(), "[\"a b\"] [\"c&d|e\"]");
    }

    #[test]
    fn what_cannot_be_undone_is_found_without_a_shell() {
        let it = Folder::new(&[]);
        let project = it.folder.path().join("project");
        let ask_with = |variables: &[(&str, &str)], words: &str, input: &str| {
            let mut words = words.split(' ').map(ToOwned::to_owned);
            let program = Program {
                name: words.next().unwrap(),
                arguments: words.collect(),
                variables: variables
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect(),
                folder: project.clone(),
            };
            it.access.why_ask(&program, input)
        };
        let ask = |words: &str, input: &str| ask_with(&[], words, input);
        assert_eq!(ask("git push", ""), None);
        assert_eq!(ask("git status", ""), None);
        assert!(ask("git push --force", "").is_some());
        assert!(ask("npm publish", "").is_some());
        // Some programs take commands from their input.
        assert_eq!(ask("bash -s", "echo \"it's fine\""), None);
        assert_eq!(ask("git commit -F -", "git push --force"), None);
        assert!(ask("bash -s", "echo \"it's fine\"\ngit push --force").is_some());
        assert!(ask("psql -h db.example.com", "DROP TABLE a").is_some());

        let level = [("LEVEL", "it's 2"), ("a_1", "")];
        assert_eq!(ask_with(&level, "git status", ""), None);
        assert!(ask_with(&level, "git push --force", "").is_some());
        let hides = ask_with(&[("SEPULKIT_AGENT", "")], "sepulkit list", "").unwrap();
        assert!(
            hides.contains("hides from Sepulkit that an agent"),
            "{hides}"
        );
        for name in ["", "1", "a b", "a=b", "git; x"] {
            let problem = ask_with(&[(name, "x")], "git status", "").unwrap();
            assert!(
                problem.ends_with("isn't the name of a variable."),
                "{problem}"
            );
        }
    }
}
