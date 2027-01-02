use std::{ffi::OsString, fs::File};

use super::*;

/// A made-up computer. Everything that's shared is in `all`, and the home folder is `home`.
struct Computer {
    _folder: tempfile::TempDir,
    root: PathBuf,
    usual: Variables,
    trusts_the_repository: bool,
}

const PROJECT: &str = r"home\src\app";

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let root = paths::real(folder.path()).unwrap();
        for file in [
            r"all\Programs\nodejs\node.exe",
            r"all\Data\chocolatey\bin\mvn.exe",
            r"all\Data\runner\keys.txt",
            r"all\Windows\cmd.exe",
            r"all\PowerShell\pwsh.exe",
            r"tools\ffmpeg\bin\ffmpeg.exe",
            r"tools\go\bin\go.exe",
            r"tools\go\src\fmt.go",
            r"tools\jdk\release",
            r"tools\sepulkit\sepulkit.exe",
            r"work\bin\mine.cmd",
            r"work\secret\plans.txt",
            r"dev\mine.cmd",
            r"dev\shop\.git\HEAD",
            r"home\.cargo\bin\cargo.exe",
            r"home\.cargo\credentials.toml",
            r"home\.rustup\settings.toml",
            r"home\AppData\Local\Microsoft\WindowsApps\pwsh.exe",
            r"home\AppData\Local\Microsoft\PowerShell\ModuleAnalysisCache-1",
            r"home\AppData\Local\Programs\Python\python.exe",
            r"home\AppData\Roaming\npm\etc\npmrc",
            r"home\scripts\mine.cmd",
            r"home\jdk\release",
            r"home\src\app\main.rs",
            r"home\src\other\main.rs",
        ] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "text").unwrap();
        }
        let at = |name: &str| root.join(name).into_os_string();
        let path = [
            r"home\scripts",
            r"home\.cargo\bin",
            r"home\AppData\Local\Microsoft\WindowsApps",
            r"home\AppData\Roaming\npm",
            r"all\Programs\nodejs",
            r"tools\go\bin",
            r"tools\ffmpeg\bin",
            // It can do what the user can, so nobody finds it in there.
            r"tools\sepulkit",
            r"work\bin",
            "dev",
            r"gone\bin",
        ];
        let path = path
            .map(at)
            .into_iter()
            .chain([r"\\made-up\tools".into(), "bin".into()]);
        let usual = [
            ("PATH", env::join_paths(path).unwrap()),
            ("USERPROFILE", at("home")),
            ("LOCALAPPDATA", at(r"home\AppData\Local")),
            ("APPDATA", at(r"home\AppData\Roaming")),
            ("TEMP", at(r"home\AppData\Local\Temp")),
            ("ProgramFiles", at(r"all\Programs")),
            ("ProgramData", at(r"all\Data")),
            ("SystemRoot", at(r"all\Windows")),
            ("ComSpec", at(r"all\Windows\cmd.exe")),
            ("JAVA_HOME", at(r"tools\jdk")),
            ("JDK_HOME", at(r"home\jdk")),
            ("NODE_EXTRA_CA_CERTS", at(r"home\scripts\mine.cmd")),
            ("Number_Of_Processors", "8".into()),
            ("GITHUB_TOKEN", "made-up".into()),
            (
                "DATABASE_URL",
                "postgres://me:made-up@localhost/shop".into(),
            ),
            ("NODE_OPTIONS", "--max-old-space-size=8192".into()),
        ];
        Self {
            _folder: folder,
            root,
            usual: usual.into_iter().collect(),
            trusts_the_repository: false,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn all(&self, names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(|name| self.at(name)).collect()
    }

    fn own(&self) -> PathBuf {
        self.at(r"home\AppData\Local\Sepulkit\strangers\1")
    }

    fn stranger(&self, project: &Path) -> Result<Stranger, NoLock> {
        let (is_from_trusted, own) = (self.trusts_the_repository, self.own());
        let mut stranger = Stranger::new(project, is_from_trusted, &own, &[], &self.usual)?;
        stranger.add_shell(&self.at(r"all\PowerShell\pwsh.exe"));
        Ok(stranger)
    }
}

#[test]
fn a_stranger_gets_the_tools_and_nothing_private() {
    let computer = Computer::new();
    let mut stranger = computer.stranger(&computer.at(PROJECT)).unwrap();
    stranger.rights.read.sort();
    let top = computer.root.ancestors().last().unwrap().to_owned();
    let read = computer.all(&[
        r"all\Data\chocolatey",
        r"all\PowerShell",
        r"all\Programs",
        r"all\Windows",
        r"home\.cargo\bin",
        r"home\.rustup",
        r"home\AppData\Local\Programs",
        r"home\AppData\Roaming\npm",
        r"tools\ffmpeg\bin",
        r"tools\go",
        r"tools\jdk",
        r"work\bin",
    ]);
    let expected = Rights {
        change: vec![computer.at(PROJECT), computer.own()],
        read,
        names: vec![top],
        deny: computer.all(&[r"home\AppData\Roaming\npm\etc"]),
        internet: false,
    };
    assert_eq!(stranger.rights(false), expected);
    let internet = true;
    assert_eq!(
        stranger.rights(true),
        Rights {
            internet,
            ..expected
        }
    );
}

#[test]
fn a_stranger_gets_no_keys() {
    let computer = Computer::new();
    let stranger = computer.stranger(&computer.at(PROJECT)).unwrap();
    let path = computer.all(&[
        r"home\.cargo\bin",
        r"home\AppData\Roaming\npm",
        r"all\Programs\nodejs",
        r"tools\go\bin",
        r"tools\ffmpeg\bin",
        r"work\bin",
        r"all\PowerShell",
    ]);
    let own = |name: &str| computer.own().join(name).into_os_string();
    let home = own("home").into_string().unwrap();
    let mut expected: Vec<(&str, OsString)> = vec![
        ("PATH", env::join_paths(path).unwrap()),
        ("ProgramFiles", computer.at(r"all\Programs").into()),
        ("ProgramData", computer.at(r"all\Data").into()),
        ("SystemRoot", computer.at(r"all\Windows").into()),
        ("ComSpec", computer.at(r"all\Windows\cmd.exe").into()),
        ("JAVA_HOME", computer.at(r"tools\jdk").into()),
        ("RUSTUP_HOME", computer.at(r"home\.rustup").into()),
        ("Number_Of_Processors", "8".into()),
        ("DOTNET_CLI_TELEMETRY_OPTOUT", "1".into()),
        ("GCM_INTERACTIVE", "never".into()),
        ("MAVEN_OPTS", format!("-Duser.home={home}").into()),
        (MODULES, own("modules")),
    ];
    assert_eq!(fs::read(own("modules")).unwrap(), b"text");
    for (name, place) in OWN {
        expected.push((name, own(place)));
        assert!(computer.own().join(place).is_dir(), "{place}");
    }
    let expected: Variables = expected.into_iter().collect();
    let text = |it: &Variables| format!("{:#?}", it.iter().collect::<Vec<_>>());
    assert_eq!(text(&stranger.variables), text(&expected));
}

/// Somebody can start a session anywhere. Programs in there would be locked in with everything that the lock is for.
#[test]
fn not_every_folder_can_have_a_lock() {
    let computer = Computer::new();
    let top = computer.root.ancestors().last().unwrap();
    for project in [top, &computer.root, &computer.own()] {
        assert!(computer.stranger(project).is_err(), "{}", project.display());
    }
    for (name, can) in [
        ("home", false),
        ("all", false),
        (r"all\Programs", false),
        (r"home\AppData\Local", false),
        (r"home\AppData\Local\Sepulkit", false),
        (PROJECT, true),
        ("work", true),
        (r"all\Programs\nodejs", true),
    ] {
        let result = computer.stranger(&computer.at(name));
        assert_eq!(result.is_ok(), can, "{name}");
    }
}

/// Whoever packs a project can write into its `.git` whatever they like.
#[test]
fn a_worktree_only_gets_a_repository_that_knows_it() {
    let mut computer = Computer::new();
    let write = |name: &str, text: String| {
        let file = computer.at(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    };
    let git = computer.at(r"home\src\other\.git");
    let own = git.join(r"worktrees\app");
    write(r"home\src\app\.git", format!("gitdir: {}\n", own.display()));
    write(r"home\src\other\.git\HEAD", "ref: refs/heads/main\n".into());
    write(
        r"home\src\other\.git\worktrees\app\commondir",
        "../..\n".into(),
    );
    let rights = |computer: &Computer| {
        let stranger = computer.stranger(&computer.at(PROJECT)).unwrap();
        let rights = stranger.rights(false);
        (rights.change, rights.read.contains(&git))
    };
    let alone = vec![computer.at(PROJECT), computer.own()];
    for other in ["elsewhere", r"home\src\other"] {
        let place = computer.at(other).join(".git");
        write(
            r"home\src\other\.git\worktrees\app\gitdir",
            format!("{}\n", place.display()),
        );
        assert_eq!(rights(&computer), (alone.clone(), false), "{other}");
    }
    let place = computer.at(PROJECT).join(".git");
    write(
        r"home\src\other\.git\worktrees\app\gitdir",
        format!("{}\n", place.display()),
    );
    // All worktrees share the rest, so that can only be read.
    assert_eq!(rights(&computer), ([&alone[..], &[own]].concat(), true));
    computer.trusts_the_repository = true;
    assert_eq!(rights(&computer), (alone, false));
}

/// Where programs of strangers can make links.
#[test]
fn nothing_is_written_through_a_link() {
    let computer = Computer::new();
    let project = computer.at(PROJECT);
    computer.stranger(&project).unwrap();
    let (own, other) = (computer.own(), computer.at("work"));
    fs::remove_dir_all(own.join("home")).unwrap();
    crate::testing::link_folder(&other, &own.join("home"));
    assert!(computer.stranger(&project).is_err());
    assert!(!other.join("AppData").exists());
    // And this one isn't made again.
    fs::remove_dir(own.join("home")).unwrap();
    fs::remove_file(own.join("modules")).unwrap();
    computer.stranger(&project).unwrap();
    assert!(!own.join("modules").exists());
}

#[test]
fn caches_go_when_nobody_needs_them() {
    let folder = tempfile::tempdir().unwrap();
    let [real, all, other] = ["real", "all", "other"].map(|it| folder.path().join(it));
    fs::create_dir(&real).unwrap();
    crate::testing::link_folder(&real, &all);
    let day = Duration::from_secs(24 * 60 * 60);
    let now = SystemTime::now();
    for (name, days) in [("new", 1), ("old", 15), ("used", 15)] {
        let own = all.join(name);
        fs::create_dir_all(own.join("cargo")).unwrap();
        let mark = File::create(mark_of(&own)).unwrap();
        mark.set_modified(now - day * days).unwrap();
    }
    fs::create_dir(all.join("half")).unwrap();
    let left = || {
        let entries = fs::read_dir(&all).unwrap();
        let mut names: Vec<_> = entries.map(|it| it.unwrap().file_name()).collect();
        names.sort();
        names
    };
    // That's what Windows makes for each lock of a project.
    let local = |name: &str| all.join(name).join(r"home\AppData\Local");
    let (locks, link) = (local("used").join("Packages"), local("new"));
    for folder in [&locks.join("1"), &link, &other.join("2")] {
        fs::create_dir_all(folder).unwrap();
    }
    crate::testing::link_folder(&other, &link.join("Packages"));
    clean(&all, now, |it| *it == all.join("used"));
    assert_eq!(left(), ["half", "new", "new.txt", "used", "used.txt"]);
    assert!(locks.join("1").exists());
    clean(&all, now + day * 15, |it| *it != all.join("half"));
    assert_eq!(left(), ["new", "new.txt", "used", "used.txt"]);
    assert!(!locks.join("1").exists());
    clean(&all, now + day * 15, |_| false);
    assert_eq!(left(), [""; 0]);
    assert!(other.join("2").exists(), "it was behind a link");
}

#[test]
fn each_project_has_its_own_caches() {
    let all = Path::new(r"C:\all");
    let of = |project: &str| own_folder(all, Path::new(project));
    assert_eq!(of(r"C:\src\app"), of(r"C:\SRC\App"));
    assert_ne!(of(r"C:\src\app"), of(r"C:\src\app2"));
    assert_eq!(of(r"C:\src\app").parent(), Some(all));
}
