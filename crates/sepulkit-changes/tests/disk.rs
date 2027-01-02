//! What's taken back on a real disk, apart from the lines of a text. Those are in the random worlds.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
};

use sepulkit_changes::{
    compare::between,
    disk::{Disk, Problem, Wish},
    git::Git,
    look::name_of,
    report::Report,
    rules::{Evidence, Piece, Undone, Who},
    state::File,
    undo::{No, What},
};
use sepulkit_saved::Store;
use sepulkit_tools::Hidden;
use tempfile::TempDir;

/// A project with Git, and the safety net next to it.
struct Project {
    folder: TempDir,
    net: Store,
}

impl Project {
    /// `settings` are for Git.
    fn new(settings: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let net = Store::new(folder.path().join("saved"));
        fs::create_dir(folder.path().join("project")).unwrap();
        let this = Self { folder, net };
        this.git(&["init", "-q", "-b", "main", "--template="]);
        for it in settings
            .iter()
            .chain(&["user.name=a", "user.email=a@example.com"])
        {
            let (name, value) = it.split_once('=').unwrap();
            this.git(&["config", name, value]);
        }
        this
    }

    fn top(&self) -> PathBuf {
        sepulkit_paths::real(&self.folder.path().join("project")).unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.top().join(name)
    }

    fn git(&self, arguments: &[&str]) -> String {
        let mut git = git()();
        git.args(arguments).current_dir(self.top());
        let done = git.stdin(Stdio::null()).output().unwrap();
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {arguments:?}: {problem}");
        String::from_utf8(done.stdout).unwrap().trim().into()
    }

    fn commit(&self) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn write(&self, name: &str, content: &[u8]) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), content).unwrap();
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.path(name)).ok()
    }

    /// The agent edits a file that's the same as in the last commit, or makes or deletes one.
    fn turn(&self, name: &str, content: Option<&[u8]>) -> Report {
        let in_git = || {
            let mut git = git()();
            git.args(["cat-file", "blob", &format!("HEAD:{name}")]);
            let done = git.current_dir(self.top()).output().unwrap();
            done.status.success().then_some(done.stdout)
        };
        let before = in_git().map(|bytes| File::in_git(&bytes));
        match content {
            Some(content) => self.write(name, content),
            None => fs::remove_file(self.path(name)).unwrap(),
        }
        let after = content.map(File::on_disk);
        let piece = Piece {
            who: Who::Edit,
            at: None,
            differences: between(&before, &after).into_iter().collect(),
            before,
            after,
        };
        Report {
            top: name_of(&self.top(), &self.top()).into(),
            evidence: Evidence {
                files: BTreeMap::from([(name.into(), vec![piece])]),
                commit: Some(self.git(&["rev-parse", "HEAD"]).into()),
                ..Evidence::default()
            },
            ..Report::default()
        }
    }

    fn undo(&self, report: &mut Report, what: What) -> Result<(), Problem> {
        let name = report.evidence.files.keys().next().unwrap().clone();
        let disk = Disk {
            git: git(),
            net: &self.net,
            hidden: &Hidden::default(),
        };
        let done: Undone = disk.undo(&Wish {
            reports: std::slice::from_ref(report),
            at: 0,
            name: &name,
            what,
            is_sure: false,
            session: "session".into(),
            command: "undo".into(),
        })?;
        report.evidence.undone.push(done);
        Ok(())
    }

    fn take_back(&self, report: &mut Report) {
        self.undo(report, What::File).unwrap();
    }

    /// What was taken back the last time.
    fn put_back(&self, report: &mut Report) {
        let id = report.evidence.undone.last().unwrap().id.clone();
        self.undo(report, What::Undone(id)).unwrap();
    }

    /// Nothing happens, and the reason isn't the disk.
    fn stops(&self, report: &mut Report) -> No {
        let kept = self.net.list().len();
        let Err(Problem::No(why)) = self.undo(report, What::File) else {
            panic!("it should have stopped");
        };
        assert_eq!(self.net.list().len(), kept);
        why
    }
}

/// Git with no settings but those of the repository.
fn git() -> Git {
    Arc::new(|| {
        let mut git = Command::new("git");
        let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
        git.env("GIT_CONFIG_GLOBAL", nothing);
        git.env("GIT_CONFIG_NOSYSTEM", "1");
        git
    })
}

#[cfg(unix)]
fn make_program(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// On Windows, the name says that.
#[cfg(windows)]
fn make_program(_: &Path) {}

fn is_program(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o111 == 0o111
    }
    #[cfg(windows)]
    path.exists()
}

#[test]
fn a_new_file_goes_to_the_safety_net_and_comes_back() {
    let project = Project::new(&[]);
    project.write("a.txt", b"a\n");
    project.commit();
    let mut report = project.turn("new/run.sh", Some(b"echo new"));
    let path = project.path("new/run.sh");
    make_program(&path);
    for _ in 0..2 {
        project.take_back(&mut report);
        assert!(!path.exists());
        assert_eq!(project.stops(&mut report), No::Done);
        project.put_back(&mut report);
        assert_eq!(project.read("new/run.sh").unwrap(), b"echo new");
        assert!(is_program(&path));
    }
    // By then, somebody else has written something there, too.
    project.write("new/run.sh", b"echo new\necho more\n");
    assert_eq!(project.stops(&mut report), No::Touched(0..2));
}

/// Git has it with other ends of lines than the disk.
#[test]
fn a_deleted_file_comes_back_as_it_was_on_the_disk() {
    let project = Project::new(&["core.autocrlf=true", "core.safecrlf=false"]);
    let text = b"one\r\ntwo\r\n";
    project.write("a b/run.sh", text);
    make_program(&project.path("a b/run.sh"));
    project.git(&["add", "-A"]);
    project.git(&["update-index", "--chmod=+x", "a b/run.sh"]);
    project.git(&["commit", "-q", "-m", "x"]);
    let mut report = project.turn("a b/run.sh", None);
    for _ in 0..2 {
        // First from Git, and then from the safety net.
        project.take_back(&mut report);
        assert_eq!(project.read("a b/run.sh").unwrap(), text);
        assert!(is_program(&project.path("a b/run.sh")));
        project.put_back(&mut report);
        assert_eq!(project.read("a b/run.sh"), None);
    }
    project.write("a b/run.sh", b"another one");
    assert_eq!(project.stops(&mut report), No::IsThere);
}

#[test]
fn lines_keep_their_ends() {
    let project = Project::new(&["core.autocrlf=true", "core.safecrlf=false"]);
    let all: String = (1..=20).map(|n| format!("{n}\r\n")).collect();
    let text = |edited: &str| all.replace("\n10\r", &format!("\n{edited}\r"));
    project.write("a.txt", text("10").as_bytes());
    project.commit();
    let mut report = project.turn("a.txt", Some(text("ten").as_bytes()));
    let more = |text: String| format!("more\r\n{text}");
    project.write("a.txt", more(text("ten")).as_bytes());
    project.take_back(&mut report);
    assert_eq!(project.read("a.txt").unwrap(), more(text("10")).as_bytes());
    project.put_back(&mut report);
    assert_eq!(project.read("a.txt").unwrap(), more(text("ten")).as_bytes());
}

#[test]
fn what_isnt_text_only_comes_back_as_a_whole() {
    let project = Project::new(&[]);
    let (old, new) = ([0, 159, 146, 150].repeat(9), [0, 1, 2].repeat(50));
    project.write("a.bin", &old);
    project.commit();
    let mut report = project.turn("a.bin", Some(&new));
    for _ in 0..2 {
        project.take_back(&mut report);
        assert_eq!(project.read("a.bin").unwrap(), old);
        project.put_back(&mut report);
        assert_eq!(project.read("a.bin").unwrap(), new);
    }
    project.write("a.bin", &[new, vec![7]].concat());
    assert_eq!(project.stops(&mut report), No::NotText);
}

#[test]
fn a_link_leads_nowhere_else() {
    let project = Project::new(&[]);
    project.write("sub/a.txt", b"old\n");
    project.commit();
    let mut report = project.turn("sub/a.txt", Some(b"new\n"));
    let theirs = project.folder.path().join("theirs");
    fs::create_dir(&theirs).unwrap();
    fs::write(theirs.join("a.txt"), "new\n").unwrap();
    fs::rename(project.path("sub"), project.path("other")).unwrap();
    link_folder(&theirs, &project.path("sub"));
    assert_eq!(project.stops(&mut report), No::IsLink);
    assert_eq!(fs::read(theirs.join("a.txt")).unwrap(), b"new\n");
}

#[cfg(unix)]
#[test]
fn a_link_isnt_a_text() {
    let project = Project::new(&[]);
    project.write("a.txt", b"a\n");
    std::os::unix::fs::symlink("a.txt", project.path("b.txt")).unwrap();
    project.commit();
    // The agent has put a file there.
    fs::remove_file(project.path("b.txt")).unwrap();
    let mut report = project.turn("b.txt", Some(b"b\n"));
    assert_eq!(project.stops(&mut report), No::IsLink);
    assert_eq!(project.read("b.txt").unwrap(), b"b\n");
    // And now there's a link again.
    fs::remove_file(project.path("b.txt")).unwrap();
    std::os::unix::fs::symlink("a.txt", project.path("b.txt")).unwrap();
    assert_eq!(project.stops(&mut report), No::IsLink);
    assert_eq!(project.read("a.txt").unwrap(), b"a\n");
}

fn link_folder(folder: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, link).unwrap();
    #[cfg(windows)]
    {
        let mut made = Command::new("cmd");
        made.args(["/d", "/c", "mklink", "/j"]).args([link, folder]);
        assert!(made.output().unwrap().status.success());
    }
}

/// Whoever has protected it doesn't want anybody to change it.
#[test]
fn if_it_isnt_possible_nothing_has_happened() {
    let project = Project::new(&[]);
    project.write("a.txt", b"old\n");
    project.commit();
    let mut report = project.turn("a.txt", Some(b"new\n"));
    let path = project.path("a.txt");
    let mut rights = fs::metadata(&path).unwrap().permissions();
    rights.set_readonly(true);
    fs::set_permissions(&path, rights.clone()).unwrap();
    let Err(Problem::Failed(why)) = project.undo(&mut report, What::File) else {
        panic!("it's protected");
    };
    assert!(why.starts_with("a.txt: "), "{why}");
    assert_eq!(project.read("a.txt").unwrap(), b"new\n");
    assert!(project.net.list().is_empty());
    #[expect(
        clippy::permissions_set_readonly_false,
        reason = "it's deleted right away"
    )]
    rights.set_readonly(false);
    fs::set_permissions(&path, rights).unwrap();
}

/// Everything that's known is in the report.
#[test]
fn it_works_without_git() {
    let project = Project::new(&[]);
    project.write("a.txt", b"one\ntwo\n");
    project.commit();
    let mut report = project.turn("a.txt", Some(b"one\nTWO\n"));
    fs::rename(project.path(".git"), project.folder.path().join("git")).unwrap();
    project.take_back(&mut report);
    assert_eq!(project.read("a.txt").unwrap(), b"one\ntwo\n");
    project.put_back(&mut report);
    // Now it would take what Git knows.
    let more = [b"more\n".repeat(5), b"one\nTWO\n".to_vec()].concat();
    project.write("a.txt", &more);
    report.evidence.undone.clear();
    assert_eq!(project.stops(&mut report), No::Unknown);
}
