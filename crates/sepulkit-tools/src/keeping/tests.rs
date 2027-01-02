//! These run real shells and the real git, outside of the folders for temporary files.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use sepulkit_core::{
    id::{ExecutionId, RequestId, SessionId},
    tool::{Tool, ToolContext, ToolOutcome, Workplace},
};
use sepulkit_saved::{About, Back, Store};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::Keeping;
use crate::{
    edit::{Edit, Write},
    paths,
    process::Variables,
    shell::{Shell, shells_for},
    testing::{Memory, link_folder, text},
};

mod random;

/// A home folder with a project, something that has nothing to do with it, and Sepulkit's own folder.
struct World {
    _root: TempDir,
    root: PathBuf,
    keeping: Arc<Keeping>,
    shells: Vec<Shell>,
    place: Workplace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Thing {
    File(Vec<u8>),
    Link(PathBuf),
}

type Things = BTreeMap<PathBuf, Thing>;

impl World {
    fn new() -> Self {
        // Neither in a folder for temporary files, nor in one that a build or git takes care of.
        let program = env::current_exe().unwrap();
        let marks = [".git", "CACHEDIR.TAG"];
        let is_marked = |folder: &Path| marks.iter().any(|mark| folder.join(mark).exists());
        let near = program
            .ancestors()
            .filter(|folder| is_marked(folder))
            .last();
        let near = near.unwrap_or(&program).parent().unwrap();
        let temporary = tempfile::tempdir_in(near).unwrap();
        let root = paths::real(temporary.path()).unwrap();
        for folder in [
            "home/project",
            "home/other",
            "home/precious",
            "temp",
            "local",
            "own",
            "scratch",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        let config = "[core]\nautocrlf = false\nlongpaths = true\n[init]\ndefaultBranch = main\n\
                      [user]\nname = a\nemail = a@a.example\n[gc]\nauto = 0\n";
        fs::write(root.join("gitconfig"), config).unwrap();
        let mut variables = Variables::own();
        let gone: Vec<_> = variables.iter().map(|(name, _)| name.to_owned()).collect();
        for name in gone.iter().filter_map(|name| name.to_str()) {
            if name.to_uppercase().starts_with("GIT_") {
                variables.remove(name);
            }
        }
        for (name, folder) in [
            ("HOME", "home"),
            ("USERPROFILE", "home"),
            ("LOCALAPPDATA", "local"),
            ("TEMP", "temp"),
            ("TMP", "temp"),
            ("TMPDIR", "temp"),
            ("GIT_CONFIG_GLOBAL", "gitconfig"),
            // Without this, git could find a repository around all of it, and clean that.
            ("GIT_CEILING_DIRECTORIES", ""),
        ] {
            variables.set(name, root.join(folder));
        }
        variables.set("GIT_CONFIG_NOSYSTEM", "1");
        let keeping = Arc::new(Keeping::new(root.join("own").join("saved")));
        Self {
            shells: shells_for(&variables, &keeping),
            keeping,
            place: Workplace {
                session: SessionId::new(),
                request: RequestId::new(),
                folder: root.join("home").join("project"),
                scratch: root.join("scratch"),
                trusted: true,
                allows_all: false,
                locks: false,
                is_from_trusted: false,
                internet: false,
                time_zone: None,
                work: None,
                trusted_folder: None,
                state: None,
                shell_folder: None,
                temporary: root.join("temp"),
            },
            _root: temporary,
            root,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        let parts = name.split('/').filter(|part| !part.is_empty());
        parts.fold(self.root.clone(), |path, part| path.join(part))
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        // Long before the agent has begun. And git takes a file with the same size and the same second for
        // the same one.
        static COUNT: AtomicU64 = AtomicU64::new(3_600);
        let age = Duration::from_secs(COUNT.fetch_add(2, Ordering::Relaxed));
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    fn try_git(&self, folder: &str, arguments: &[&str]) -> Output {
        let mut git = Command::new("git");
        git.current_dir(self.path(folder)).args(arguments);
        git.env("GIT_CONFIG_NOSYSTEM", "1");
        git.env("GIT_CONFIG_GLOBAL", self.path("gitconfig"));
        git.env("GIT_CEILING_DIRECTORIES", &self.root);
        git.output().unwrap()
    }

    #[track_caller]
    fn git(&self, folder: &str, arguments: &[&str]) {
        let done = self.try_git(folder, arguments);
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {arguments:?}: {problem}");
    }

    fn check(&self, tool: &dyn Tool, arguments: &Value) -> Option<String> {
        tool.check(arguments, &self.place).unwrap().needs_approval
    }

    fn context(&self, approved: Option<String>) -> ToolContext {
        ToolContext {
            execution: ExecutionId::new(),
            approved,
            place: self.place.clone(),
            scratch: self.place.scratch.clone(),
            blobs: Arc::<Memory>::default(),
            cancel: Default::default(),
            detach: Default::default(),
            live_output: Arc::new(|_| {}),
            instructions: Arc::new(|_| Vec::new()),
        }
    }

    /// Whoever has to agree does.
    async fn run(&mut self, tool: &dyn Tool, arguments: Value) -> ToolOutcome {
        let question = self.check(tool, &arguments);
        let outcome = tool.run(arguments, self.context(question)).await;
        if let Some(state) = &outcome.state {
            self.place.state = Some(state.clone()).filter(|state| !state.is_null());
        }
        outcome
    }

    async fn shell(&mut self, shell: &Shell, command: &str) -> String {
        text(&self.run(shell, json!({ "command": command })).await)
    }

    fn editors(&self) -> (Edit, Write) {
        let keeping = || self.keeping.clone();
        (
            Edit::new(Arc::default(), keeping(), Arc::default()),
            Write::new(Arc::default(), keeping()),
        )
    }

    fn store(&self) -> Store {
        Store::new(self.path("own/saved"))
    }

    fn quoted(&self, name: &str) -> String {
        format!("'{}'", quoted(&self.path(name)))
    }

    fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.path(name)).ok()
    }

    /// Brings back everything of the last command that has thrown something away.
    fn bring_back(&self) -> Vec<Back> {
        let store = self.store();
        let mut last = store.list().remove(0);
        let id = ExecutionId::new().to_string();
        let about = About::new(id, String::new(), String::new(), &self.root);
        let done = store.restore(&mut last, |_| true, about);
        done.into_iter().map(|(_, back)| back).collect()
    }

    /// What an agent and its user hear about the last command.
    fn saved(&self, files: &str, them: &str) -> String {
        let store = self.store();
        let last = store.list().remove(0);
        let id = store.short(&last.about.id).to_owned();
        format!(
            "Saved {files} that this throws away. To get {them} back: sepulkit saved --restore {id}\n"
        )
    }

    /// Everything in a folder that isn't part of a repository.
    fn things(&self, folder: &str) -> Things {
        let mut things = Things::new();
        let mut open = vec![self.path(folder)];
        while let Some(folder) = open.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                // On Windows, it can be about to go.
                let Ok(about) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if about.is_symlink() {
                    things.insert(path.clone(), Thing::Link(fs::read_link(&path).unwrap()));
                } else if about.is_dir() {
                    if path.file_name().unwrap() != ".git" {
                        open.push(path);
                    }
                } else {
                    things.insert(path.clone(), Thing::File(content(&path)));
                }
            }
        }
        things
    }

    /// Everything that can be had back.
    fn kept(&self) -> Things {
        let mut things = Things::new();
        for entry in self.store().list() {
            let files = entry.files();
            things.extend(files.map(|file| (file.path.clone(), Thing::File(content(&file.place)))));
        }
        things
    }
}

/// Also if a command has forbidden to read it.
fn content(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    if fs::File::open(path).is_err() {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o600);
        fs::set_permissions(path, mode).unwrap();
    }
    fs::read(path).unwrap()
}

fn quoted(path: &Path) -> String {
    let path = path.to_str().unwrap();
    match cfg!(windows) {
        true => path.replace('\'', "''"),
        false => path.replace('\'', r"'\''"),
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.shells.clear();
        // Otherwise its folders can't be deleted.
        #[cfg(windows)]
        crate::process::settle();
        // PowerShell still writes something when it ends, and makes the folder for that once more.
        let begun = Instant::now();
        while self.root.exists() && begun.elapsed() < Duration::from_secs(5) {
            let _ = fs::remove_dir_all(&self.root);
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// Picks the text for the shell of this system.
fn on<'a>(powershell: &'a str, bash: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { bash }
}

#[tokio::test]
async fn whatever_is_deleted_can_come_back() {
    let mut world = World::new();
    for shell in std::mem::take(&mut world.shells) {
        world.write("home/other/a.txt", "a");
        world.write("home/other/b/c.txt", "c");
        let command = format!("echo x; rm -r {}", world.quoted("home/other"));
        // Nobody has to agree to less because of that.
        let question = world.check(&shell, &json!({ "command": command }));
        assert!(question.unwrap().ends_with("which is outside the project."));
        let done = world.shell(&shell, &command).await;
        let saved = world.saved("2 files", "them");
        assert_eq!(done, format!("x\n{saved}Exit code: 0"));
        assert!(!world.path("home/other").exists());
        assert_eq!(world.bring_back(), [Back::Restored, Back::Restored]);
        assert_eq!(world.read("home/other/b/c.txt").as_deref(), Some("c"));
        assert!(world.store().list().is_empty());
    }
}

/// If a command fails, nobody should have a second name for a file that somebody goes on with.
#[tokio::test]
async fn nothing_is_kept_of_what_is_still_there() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    world.write("home/other/a.txt", "a");
    let file = world.quoted("home/other/a.txt");
    let command = on("if ($false) { rm FILE }", "false && rm FILE; true");
    let done = world.shell(&shell, &command.replace("FILE", &file)).await;
    assert_eq!(done, "Exit code: 0");
    world.write("home/other/b.txt", "b");
    let new = world.quoted("home/other/c.txt");
    for command in [
        &*format!("mv {file} {new}"),
        // Only running these tells where something goes.
        on(
            "foreach ($x in gci ../other) { mv $x.FullName ($x.FullName + '.md') }",
            "for x in ../other/*; do mv \"$x\" \"${x%.txt}.md\"; done",
        ),
        on(
            "$x = Get-Date -Format yyyy; md ../in$x | Out-Null; mv ../other/*.md ../in$x",
            "x=$(date +%Y); mkdir ../in$x; mv ../other/*.md ../in$x",
        ),
    ] {
        assert_eq!(world.shell(&shell, command).await, "Exit code: 0");
    }
    assert!(world.things("home/other").is_empty());
    assert!(world.store().list().is_empty());
}

#[tokio::test]
async fn several_files_can_get_the_same_name() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    for name in ["a", "b", "c"] {
        world.write(&format!("home/other/{name}.txt"), name);
    }
    let command = on(
        "gci ../other | mv -Destination ../new -Force",
        "for x in ../other/*; do mv -f \"$x\" ../new; done",
    );
    let done = world.shell(&shell, command).await;
    // Only the last one is left.
    assert_eq!(done, world.saved("2 files", "them") + "Exit code: 0");
    assert_eq!(world.read("home/new").as_deref(), Some("c"));
}

#[tokio::test]
async fn an_old_content_can_come_back_too() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    let (edit, write) = world.editors();
    world.write("home/project/a.txt", "old");
    let read = |world: &World| world.read("home/project/a.txt").unwrap();
    let saved = |world: &World| world.saved("1 file", "it") + "Exit code: 0";
    // It doesn't matter whether anybody knows the program.
    let copy = on(
        "cmd /c 'copy /y new.txt a.txt >nul'",
        "ed -s a.txt <<< $'1c\\nnew\\n.\\nw' > /dev/null 2>&1",
    );
    world.write("home/project/new.txt", "new\n");
    for command in ["echo new > a.txt", copy] {
        let done = world.shell(&shell, command).await;
        assert_eq!(done, saved(&world), "{command}");
        assert_eq!(world.bring_back(), [Back::Exchanged]);
        assert_eq!(read(&world), "old");
        fs::remove_dir_all(world.path("own/saved")).unwrap();
        // Whatever comes back is still from somebody else.
        world.write("home/project/a.txt", "old");
    }
    let new = json!({ "path": "a.txt", "content": "new" });
    let done = text(&world.run(&write, new.clone()).await);
    assert!(
        done.ends_with(world.saved("1 file", "it").trim_end()),
        "{done}"
    );

    // From now on, it's the agent's own, and nobody misses that.
    let next = json!({ "path": "a.txt", "content": "next" });
    let change = json!({ "path": "a.txt", "old_text": "next", "new_text": "last" });
    for (tool, arguments) in [(&write as &dyn Tool, next), (&edit, change)] {
        let done = text(&world.run(tool, arguments).await);
        assert!(!done.contains("Saved"), "{done}");
    }
    assert_eq!(world.shell(&shell, "rm a.txt").await, "Exit code: 0");

    // But not what somebody else has written since.
    world.run(&write, new).await;
    fs::write(world.path("home/project/a.txt"), "theirs").unwrap();
    assert_eq!(world.shell(&shell, "rm a.txt").await, saved(&world));
    assert_eq!(world.bring_back(), [Back::Restored]);
    // What the agent has only edited isn't its own either.
    let change = json!({ "path": "a.txt", "old_text": "theirs", "new_text": "ours" });
    world.run(&edit, change).await;
    assert_eq!(world.shell(&shell, "rm a.txt").await, saved(&world));

    // One call can be about files of both kinds.
    let mine = json!({ "path": "mine.txt", "content": "next" });
    world.run(&write, mine).await;
    world.write("home/project/a.txt", "next");
    let change = |path: &str| json!({ "path": path, "old_text": "next", "new_text": "last" });
    let changes = json!({ "changes": [change("mine.txt"), change("a.txt")] });
    world.run(&edit, changes).await;
    assert_eq!(read(&world), "last");
    assert_eq!(world.shell(&shell, "rm mine.txt").await, "Exit code: 0");
    assert_eq!(world.shell(&shell, "rm a.txt").await, saved(&world));
}

/// The clock of a disk only moves every few milliseconds, so two changes can have the same time.
#[test]
fn what_somebody_else_has_written_at_the_same_moment_is_theirs() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("a.txt");
    let (keeping, session) = (Keeping::default(), SessionId::new());
    let begun = SystemTime::now();
    fs::write(&path, "new").unwrap();
    keeping.has_written(session, path.clone(), begun);
    assert!(keeping.is_own(session, &path));
    let moment = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "theirs").unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(moment).unwrap();
    assert!(!keeping.is_own(session, &path));
}

/// Whoever adds something to a file, or writes the same once more, hasn't written all of it.
#[tokio::test]
async fn what_somebody_else_has_written_stays_theirs() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    let (_, write) = world.editors();
    let again = on(
        "$x = Get-Content -Raw a.txt; Set-Content -NoNewline a.txt $x",
        "x=$(cat a.txt); printf %s \"$x\" > a.txt",
    );
    let renamed = on(
        "mv a.txt b.txt; Add-Content b.txt more",
        "mv a.txt b.txt; echo more >> b.txt",
    );
    for (command, name) in [
        (
            on("Add-Content a.txt more", "echo more | tee -a a.txt"),
            "a.txt",
        ),
        (again, "a.txt"),
        ("write", "a.txt"),
        (renamed, "b.txt"),
    ] {
        world.write("home/project/a.txt", "the work of a day");
        let read = |world: &World| world.read(&format!("home/project/{name}"));
        match command {
            "write" => {
                let more = json!({ "path": "a.txt", "content": "the work of a day, and more" });
                let done = text(&world.run(&write, more).await);
                assert!(!done.contains("Saved"), "{done}");
            }
            command => drop(world.shell(&shell, command).await),
        }
        let content = read(&world).unwrap();
        assert!(
            content.starts_with("the work of a day"),
            "{command}: {content}"
        );
        world.shell(&shell, &format!("rm {name}")).await;
        assert_eq!(world.bring_back(), [Back::Restored], "{command}");
        assert_eq!(read(&world), Some(content), "{command}");
    }
}

#[tokio::test]
async fn what_isnt_saved_has_a_line() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    world.write("home/other/large.bin", "");
    world.write("home/other/notes.txt", "a");
    let large = world.path("home/other/large.bin");
    let file = fs::OpenOptions::new().write(true).open(&large);
    file.unwrap().set_len((1 << 30) + 1).unwrap();
    let command = format!("rm -r {}", world.quoted("home/other"));
    let done = world.shell(&shell, &command).await;
    // The small ones are there all the same.
    let saved = world.saved("1 file", "it");
    let not_saved = format!("Not saved: `{}` (too much to save)\n", large.display());
    assert_eq!(done, format!("{saved}{not_saved}Exit code: 0"));

    fs::remove_dir_all(world.path("own/saved")).unwrap();
    world.write("own/saved", "nothing can be saved in there");
    world.write("home/other/notes.txt", "a");
    let done = world.shell(&shell, &command).await;
    assert!(done.starts_with("Not saved: `"), "{done}");
    assert_eq!(world.read("home/other/notes.txt"), None);
}
/// Git asks nobody, and says nothing about what it was told to ignore.
#[tokio::test]
async fn what_git_throws_away_is_saved() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    let project = "home/project";
    world.git(project, &["init", "-q"]);
    world.write("home/project/.gitignore", ".env\ndist\n");
    world.write("home/project/package.json", "{}");
    let commit = |world: &World, content: &str| {
        world.write("home/project/a.txt", content);
        world.git(project, &["add", "-A"]);
        world.git(project, &["commit", "-qm", content]);
    };
    // Git takes a file with the same size and the same second for the same one.
    commit(&world, "one");
    world.git(project, &["checkout", "-qb", "other"]);
    commit(&world, "the second");
    world.git(project, &["checkout", "-q", "main"]);
    commit(&world, "three");
    let merged = world.try_git(project, &["merge", "-q", "other"]);
    assert!(!merged.status.success());
    let fix = world.path("home/fix");
    world.git(
        project,
        &["worktree", "add", "-q", "-b", "fix", fix.to_str().unwrap()],
    );
    for (command, name, content) in [
        ("git merge --abort", "project/a.txt", "half of it is solved"),
        ("git checkout -q a.txt", "project/a.txt", "changed"),
        ("git reset -q --hard", "project/a.txt", "changed"),
        ("git clean -fdxq", "project/.env", "KEY=1"),
        ("git clean -fdq", "project/new/b.txt", "new"),
        ("git worktree remove ../fix", "fix/.env", "KEY=1"),
    ] {
        world.write("home/project/dist/x.js", "a build makes it again");
        let name = format!("home/{name}");
        world.write(&name, content);
        let done = world.shell(&shell, command).await;
        assert_eq!(
            done,
            world.saved("1 file", "it") + "Exit code: 0",
            "{command}"
        );
        assert_ne!(world.read(&name).as_deref(), Some(content), "{command}");
        let back = world.bring_back();
        assert!(
            !matches!(back[..], [Back::Failed(_)]),
            "{command}: {back:?}"
        );
        assert_eq!(world.read(&name).as_deref(), Some(content), "{command}");
        let _ = fs::remove_file(world.path(&name));
        world.git(project, &["checkout", "-q", "a.txt"]);
    }
    // It's the name of a branch, and nothing gets lost.
    let done = world.shell(&shell, "git checkout -q -b more").await;
    assert_eq!(done, "Exit code: 0");
    // But another one can have what should be ignored here.
    world.write("home/project/.env", "KEY=2");
    world.git(project, &["add", "-f", ".env"]);
    world.git(project, &["commit", "-qm", "with .env"]);
    world.git(project, &["checkout", "-q", "main"]);
    world.write("home/project/.env", "KEY=1");
    let done = world.shell(&shell, "git checkout -q -b mine more").await;
    assert_eq!(done, world.saved("1 file", "it") + "Exit code: 0");
    assert_eq!(world.bring_back(), [Back::Exchanged]);
    assert_eq!(world.read("home/project/.env").as_deref(), Some("KEY=1"));
    // By its name, git also replaces a file that it doesn't know here.
    world.write("home/project/new.txt", "theirs");
    world.git(project, &["add", "-Af"]);
    world.git(project, &["commit", "-qm", "with a new file"]);
    world.git(project, &["checkout", "-q", "main"]);
    world.write("home/project/new.txt", "mine");
    let done = world.shell(&shell, "git checkout -q mine new.txt").await;
    assert_eq!(done, world.saved("1 file", "it") + "Exit code: 0");
    // Everything is in a commit or a stash, so nothing gets lost.
    world.write("home/project/a.txt", "changed");
    let command = "git add -A; git commit -qm mine; git checkout -q other; git checkout -q main";
    assert_eq!(world.shell(&shell, command).await, "Exit code: 0");
    world.write("home/project/a.txt", "changed again");
    let done = world
        .shell(&shell, "git stash -q; git checkout -q other")
        .await;
    assert_eq!(done, "Exit code: 0");
}

/// Two of them can run at once, also with the same files.
#[tokio::test]
async fn two_commands_at_once_dont_get_in_each_others_way() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    for name in ["a", "b", "both"] {
        for number in 0..20 {
            let content = format!("{name} {number}");
            world.write(&format!("home/other/{name}/{number}.txt"), &content);
        }
    }
    let before = world.things("home/other");
    let run = |own: &str| {
        let (own, both) = (format!("home/other/{own}"), world.quoted("home/other/both"));
        let ignores = on("-ErrorAction Ignore; $true", "2>/dev/null; true");
        let command = format!("rm -r {}; rm -r {both} {ignores}", world.quoted(&own));
        shell.run(json!({ "command": command }), world.context(None))
    };
    let (one, other) = tokio::join!(run("a"), run("b"));
    for done in [one, other] {
        assert!(text(&done).contains("Saved "), "{}", text(&done));
    }
    assert!(world.things("home/other").is_empty());
    assert_eq!(world.kept(), before);
}

#[tokio::test]
async fn a_command_in_the_background_says_it_at_its_end() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    world.write("home/other/a.txt", "a");
    let file = world.quoted("home/other/a.txt");
    let wait = on("Start-Sleep 3", "sleep 3");
    let arguments = json!({ "command": format!("{wait}; rm {file}"), "background": "task" });
    let context = world.context(None);
    let call = context.execution;
    let begun = shell.run(arguments, context).await;
    assert!(!text(&begun).contains("Saved"), "{}", text(&begun));
    let end = shell.ongoing().end_of(call).await.unwrap();
    assert!(text(&end).contains(&world.saved("1 file", "it")));
    assert_eq!(end.details["saved"]["files"], 1);
}

/// A server mostly gets the file that the user is working on.
#[tokio::test]
async fn what_the_user_writes_while_a_server_runs_stays_theirs() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    let (_, write) = world.editors();
    world.write("home/project/app.txt", "old");
    let command = on(
        "where.exe app.txt; Start-Sleep 60",
        "expr app.txt : b; sleep 60",
    );
    let arguments = json!({ "command": command, "background": "server" });
    let context = world.context(None);
    let call = context.execution;
    shell.run(arguments, context).await;
    fs::write(world.path("home/project/app.txt"), "theirs").unwrap();
    assert!(shell.ongoing().stop(call));
    shell.ongoing().end_of(call).await.unwrap();
    assert!(world.store().list().is_empty());
    let new = json!({ "path": "app.txt", "content": "new" });
    let done = text(&world.run(&write, new).await);
    assert!(
        done.ends_with(world.saved("1 file", "it").trim_end()),
        "{done}"
    );
}

/// The first time, the agent only hears that it would run in the other PowerShell.
#[cfg(windows)]
#[tokio::test]
async fn a_command_that_waits_for_another_try_is_saved_when_it_runs() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    let which = "(Get-Process -Id $PID).ProcessName";
    if !world.shell(&shell, which).await.starts_with("pwsh") {
        return;
    }
    world.write("home/other/a.txt", "a");
    let command = format!("rm {}", world.quoted("home/other/a.txt"));
    shell.get_stuck().await;
    let done = world.shell(&shell, &command).await;
    assert!(done.contains("This command hasn't run"), "{done}");
    assert_eq!(world.read("home/other/a.txt").as_deref(), Some("a"));
    assert!(world.store().list().is_empty());
    let done = world.shell(&shell, &command).await;
    assert_eq!(done, world.saved("1 file", "it") + "Exit code: 0");
    assert_eq!(world.bring_back(), [Back::Restored]);
    assert_eq!(
        world.shell(&shell, which).await.lines().next(),
        Some("powershell")
    );
}

/// Nobody can say what these delete before they do.
#[tokio::test]
async fn a_name_that_nobody_knows_is_saved_if_it_is_here() {
    let mut world = World::new();
    let shell = world.shells.remove(0);
    world.write("home/other/b.txt", "b");
    for (list, is_here) in [("a.txt", true), ("../other/b.txt", false)] {
        world.write("home/project/a.txt", "a");
        world.write("home/project/list", list);
        let command = on("rm (Get-Content list)", "rm $(cat list)");
        let done = world.shell(&shell, command).await;
        let (saved, more) = match is_here {
            true => (world.saved("1 file", "it"), "what else"),
            false => (String::new(), "what"),
        };
        let expected = format!(
            "{saved}Not saved: {more} this has deleted (only running it tells that)\nExit code: 0"
        );
        assert_eq!(done, expected);
    }
}
