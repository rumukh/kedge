//! How Sepulkit gets onto a computer, and from one release to the next. CI does the same with real
//! releases on computers that have never seen Sepulkit, see `.github/workflows/release.yml`.

#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::Duration,
};

use sepulkit_supervisor::{
    state::Version,
    version::{self, hash, program},
};
use sepulkit_tests::{
    Flavour,
    script::{call, prompt, say},
};
use serde_json::{Value, json};

#[cfg(windows)]
use crate::lists::add_launcher;
use crate::{
    published::{LAUNCHER_NAME, PLACE, Releases, system, unpacked},
    rig::{CLI, Rig, is_complete, wait_until},
};

fn run(rig: &Rig, program: &Path, arguments: &[&str]) -> Output {
    let mut command = rig.command_for(program);
    command.args(arguments).output().unwrap()
}

fn install(rig: &Rig, release: &Path, arguments: &[&str]) -> Output {
    let sepulkit = program::path(release, program::CLI);
    run(rig, &sepulkit, &[&["install"], arguments].concat())
}

/// The path that never changes.
fn sepulkit(rig: &Rig, arguments: &[&str]) -> Output {
    let bin = rig.place.folder.join("bin");
    run(rig, &program::path(&bin, program::CLI), arguments)
}

fn works(output: &Output) -> String {
    let words = words(output);
    assert!(output.status.success(), "{words}");
    words
}

fn fails(output: &Output) -> String {
    let words = words(output);
    assert!(!output.status.success(), "{words}");
    words
}

fn words(output: &Output) -> String {
    let all = [&*output.stdout, &*output.stderr].concat();
    String::from_utf8_lossy(&all).into_owned()
}

fn counts(rig: &Rig) -> String {
    rig.state().current.unwrap().name
}

/// The one in its place comes with this version.
fn launcher_is_from(rig: &Rig, version: &str) -> bool {
    let manifest = rig.versions().manifest(&Version::named(version)).unwrap();
    let hash = hash(&rig.place.folder.join(&*LAUNCHER_NAME)).ok();
    hash.as_ref() == Some(&manifest.files[&*LAUNCHER_NAME])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_is_installed_from_its_folder() {
    let rig = Rig::without_versions();
    let first = unpacked(&rig, "0.2.0");
    let damaged = first.join("licences.txt");
    let licences = fs::read(&damaged).unwrap();
    fs::write(&damaged, "Something else").unwrap();
    assert!(fails(&install(&rig, &first, &[])).contains("licences.txt is damaged"));
    fs::write(&damaged, licences).unwrap();
    assert!(works(&install(&rig, &first, &[])).contains("Sepulkit runs now"));
    assert_eq!(counts(&rig), "0.2.0");
    let listed = works(&sepulkit(&rig, &["versions"]));
    assert!(
        listed.contains("0.2.0") && listed.contains("a release"),
        "{listed}"
    );
    assert!(works(&install(&rig, &first, &[])).contains("nothing has changed"));
    // A virus scanner has taken it away. Without it, nobody finds Sepulkit.
    fs::remove_file(rig.place.folder.join(&*LAUNCHER_NAME)).unwrap();
    works(&install(&rig, &first, &[]));
    assert!(launcher_is_from(&rig, "0.2.0"));

    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // Whoever takes the wrong one from the folder with all downloads.
    let earlier = unpacked(&rig, "0.1.0");
    assert!(fails(&install(&rig, &earlier, &[])).contains("later than 0.1.0"));
    assert_eq!(counts(&rig), "0.2.0");
    // Each one also brings its own launchers.
    for number in ["0.3.0", "0.4.0", "0.10.0"] {
        works(&install(&rig, &unpacked(&rig, number), &[]));
        client.settles(number).await;
        wait_until("the launcher", || launcher_is_from(&rig, number));
    }
    assert!(is_complete(&client.ask(&talk, "Are you there?").await));

    // What somebody has built here isn't in any release.
    rig.add_version("own", Flavour::Good);
    client.want("own", None).await;
    client.settles("own").await;
    let last = unpacked(&rig, "0.11.0");
    assert!(fails(&install(&rig, &last, &[])).contains("would be gone"));
    works(&install(&rig, &last, &["--anyway"]));
    client.settles("0.11.0").await;
    assert!(rig.state().before.contains(&Version::named("own")));
}

/// A shell or an agent can start it at any moment.
#[cfg(target_os = "linux")]
#[test]
fn a_launcher_starts_while_another_one_takes_its_place() {
    let rig = Rig::supervised();
    let bin = rig.place.folder.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let launcher = program::path(&bin, program::CLI);
    let copies = ["a", "b"].map(|name| rig.project().join(name));
    for copy in &copies {
        fs::copy(crate::rig::LAUNCHER, copy).unwrap();
    }
    let put = |copy: &Path| {
        let new = bin.join("new");
        // Nobody can start a program while somebody still writes it.
        fs::hard_link(copy, &new).unwrap();
        fs::rename(&new, &launcher).unwrap();
    };
    put(&copies[0]);
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut next = copies.iter().cycle().skip(1);
            while !is_over.load(Ordering::Relaxed) {
                put(next.next().unwrap());
            }
        });
        let start = |_| run(&rig, &launcher, &["--version"]);
        let failed = (0..200).map(start).find(|output| !output.status.success());
        is_over.store(true, Ordering::Relaxed);
        assert!(failed.is_none(), "{failed:?}");
    });
}

/// It's still what the user wants to have.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_can_take_the_place_of_one_that_doesnt_start_any_more() {
    let rig = Rig::without_versions();
    works(&install(&rig, &unpacked(&rig, "0.2.0"), &[]));
    works(&sepulkit(&rig, &["stop-host"]));
    let host = rig
        .versions()
        .program(&Version::named("0.2.0"), program::HOST);
    fs::remove_file(host).unwrap();
    let earlier = unpacked(&rig, "0.1.0");
    assert!(fails(&install(&rig, &earlier, &[])).contains("later than 0.1.0"));
    assert_eq!(counts(&rig), "0.2.0");
    assert!(works(&install(&rig, &earlier, &["--anyway"])).contains("Sepulkit runs now"));
    assert_eq!(counts(&rig), "0.1.0");
}

/// For example one from before there were versions.
#[tokio::test(flavor = "multi_thread")]
async fn a_sepulkit_that_cant_change_has_to_end_first() {
    let rig = Rig::without_versions();
    rig.start_host();
    drop(rig.client().await);
    let release = unpacked(&rig, "0.2.0");
    let problem = fails(&install(&rig, &release, &[]));
    assert!(problem.contains("`sepulkit stop-host`"), "{problem}");
    assert_eq!(rig.versions().all().len(), 0);

    let sepulkit = program::path(&release, program::CLI);
    works(&run(&rig, &sepulkit, &["stop-host"]));
    assert_eq!(rig.wait_for_end(), Some(0));
    assert!(works(&install(&rig, &release, &[])).contains("Sepulkit runs now"));
    assert_eq!(counts(&rig), "0.2.0");
}

fn link_folder(folder: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder, link).unwrap();
    #[cfg(windows)]
    {
        // Unlike other links, this kind needs no special rights.
        let mut made = Command::new("cmd");
        made.args(["/d", "/c", "mklink", "/j"]).args([link, folder]);
        assert!(made.output().unwrap().status.success());
    }
}

/// For other programs, the folder of the test is the one that Sepulkit usually has, but only a link leads
/// there. Many people have it like that because their first disk is full.
struct Linked {
    variable: &'static str,
    /// Its value.
    above: PathBuf,
    link: PathBuf,
}

impl Linked {
    fn new(rig: &Rig) -> Self {
        let above = rig.project().join("usual");
        let (variable, name) = match std::env::consts::OS {
            "windows" => ("LOCALAPPDATA", "Sepulkit"),
            "macos" => ("HOME", "Library/Application Support/Sepulkit"),
            _ => ("XDG_DATA_HOME", "sepulkit"),
        };
        let link = above.join(name);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        link_folder(&rig.place.folder, &link);
        Self {
            variable,
            above,
            link,
        }
    }

    fn run(&self, rig: &Rig, program: &Path, arguments: &[&str]) -> Output {
        let mut command = rig.command_for(program);
        command
            .env(self.variable, &self.above)
            .env_remove("SEPULKIT_FOLDER");
        command.args(arguments).output().unwrap()
    }
}

/// Whoever doesn't want Sepulkit any more gets rid of it, whatever it's doing. What they've done with
/// it is still there if they ever come back.
#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_can_be_removed_while_it_works() {
    let rig = Rig::without_versions();
    let release = unpacked(&rig, "0.1.0");
    works(&install(&rig, &release, &[]));
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, "Is anybody there?").await;
    rig.hold("long");
    let steps = [call("run", json!({ "id": "long" })), say("Done.")];
    client
        .prompt(&talk, "p", &prompt("Work", &steps))
        .await
        .unwrap();
    rig.command("long").await;
    // Somebody else follows that. This one would start the next host.
    let bin = rig.place.folder.join("bin");
    let mut wait = rig.command_for(program::path(&bin, program::CLI));
    let mut wait = wait.args(["wait", talk.session.as_str()]).spawn().unwrap();

    #[cfg(windows)]
    {
        add_launcher(&rig.place.folder);
        works(&sepulkit(&rig, &["autostart", "on"]));
    }

    // Without an answer, nothing happens.
    assert!(fails(&sepulkit(&rig, &["uninstall"])).contains("Nothing has changed"));
    assert!(rig.is_running());
    let linked = Linked::new(&rig);
    let own = program::path(&bin, program::CLI);
    let words = works(&linked.run(&rig, &own, &["uninstall", "--yes"]));
    assert!(words.contains("still in"), "{words}");
    assert!(!wait.wait().unwrap().success());
    assert!(!rig.is_running());
    let left = fs::read_dir(&rig.place.folder).unwrap();
    let left = left.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let left: Vec<_> = left.collect();
    let is_there = |name: &str| left.iter().any(|it| it == name);
    assert!(is_there("sessions") && is_there("device-key"));
    #[cfg(windows)]
    assert_eq!(rig.lists.command(), None);
    // Not even Sepulkit's own folder is empty.
    assert!(linked.link.exists());
    assert!(!is_there("logs") && !is_there("lock"), "{left:?}");
    // On Windows, the programs that do this can't delete themselves.
    assert_eq!(is_there("versions"), cfg!(windows), "{left:?}");
    assert_eq!(
        words.contains("can't delete themselves"),
        cfg!(windows),
        "{words}"
    );

    works(&install(&rig, &release, &[]));
    let mut client = rig.client().await;
    client.open(&talk, None).await;
    assert!(client.chat(&talk).turns.iter().any(is_complete));
}

/// The uninstaller for Windows does this.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_sepulkit_removes_everything() {
    let rig = Rig::without_versions();
    works(&install(&rig, &unpacked(&rig, "0.1.0"), &[]));
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, "Is anybody there?").await;
    drop(client);
    let copy = program::path(&rig.project(), program::CLI);
    fs::copy(CLI, &copy).unwrap();
    // Nobody but this Sepulkit has something in its folder, not even the test.
    works(&sepulkit(&rig, &["stop-host"]));
    for entry in fs::read_dir(&rig.place.folder).unwrap() {
        let path = entry.unwrap().path();
        let end = path.extension().and_then(|end| end.to_str());
        let name = path.file_name().unwrap().to_str().unwrap();
        if matches!(end, Some("txt" | "jsonl")) && name != "cli-history.txt" {
            fs::remove_file(path).unwrap();
        }
    }
    let linked = Linked::new(&rig);
    #[cfg(windows)]
    {
        // It's wanted, but some programs are gone, such as what Windows would start.
        rig.lists.start(&add_launcher(&linked.link));
        fs::remove_dir_all(rig.place.folder.join("bin")).unwrap();
    }
    let remove = ["uninstall", "--yes", "--with-data"];
    assert!(works(&linked.run(&rig, &copy, &remove)).contains("Sepulkit is gone."));
    #[cfg(windows)]
    assert_eq!(rig.lists.command(), None);
    assert!(!rig.place.folder.exists());
    assert!(fs::symlink_metadata(&linked.link).is_err());
}

/// Somebody has two windows open. In the end, Sepulkit is there and works, or it's gone, and everybody
/// has said the right thing about it. With `SEPULKIT_ROUNDS`, there are so many rounds.
#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_can_come_and_go_at_the_same_time() {
    let rig = Rig::without_versions();
    let release = unpacked(&rig, "0.1.0");
    let linked = Linked::new(&rig);
    let mut rounds = vec![
        (0, false),
        (0, true),
        (300, true),
        (900, false),
        (1800, true),
    ];
    if let Ok(count) = std::env::var("SEPULKIT_ROUNDS") {
        let count: u64 = count.parse().unwrap();
        rounds = (0..count)
            .map(|it| (it * 137 % 2000, it % 2 == 0))
            .collect();
    }
    for (pause, with_data) in rounds {
        works(&install(&rig, &release, &[]));
        if !linked.link.exists() {
            // It has gone with everything else.
            link_folder(&rig.place.folder, &linked.link);
        }
        let mut remove = vec!["uninstall", "--yes"];
        remove.extend(with_data.then_some("--with-data"));
        thread::scope(|scope| {
            let again = scope.spawn(|| {
                thread::sleep(Duration::from_millis(pause));
                install(&rig, &release, &[])
            });
            let removed = linked.run(&rig, Path::new(CLI), &remove);
            let again = again.join().unwrap();
            let versions = rig.versions().all().len();
            println!("{pause} {with_data}: {versions} versions, {again:?}, {removed:?}");
            if rig.is_running() {
                works(&again);
                works(&sepulkit(&rig, &["list"]));
            } else {
                works(&removed);
                assert_eq!(versions, 0);
            }
        });
    }
}

/// The new version is in its place, but it doesn't count yet. Either it was there when the
/// uninstaller came, or it came right after that.
#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_is_removed_just_when_a_new_version_comes() {
    for is_gone in [true, false] {
        let rig = Rig::without_versions();
        let linked = Linked::new(&rig);
        works(&install(&rig, &unpacked(&rig, "0.1.0"), &[]));
        let release = unpacked(&rig, "0.2.0");
        // The new one waits for this before it takes over.
        let launchers = File::create(rig.place.folder.join("versions/launchers.lock")).unwrap();
        launchers.lock().unwrap();
        thread::scope(|scope| {
            let installed = scope.spawn(|| install(&rig, &release, &[]));
            let new = Version::named("0.2.0");
            wait_until("the new version", || {
                rig.versions().manifest(&new).is_some()
            });
            works(&linked.run(&rig, Path::new(CLI), &["uninstall", "--yes"]));
            assert_eq!(rig.versions().all().len(), 0);
            if !is_gone {
                let (manifest, sources) = version::unpacked(&release).unwrap();
                rig.versions().add(manifest, &sources).unwrap();
            }
            drop(launchers);
            let installed = installed.join().unwrap();
            if is_gone {
                let problem = fails(&installed);
                assert!(problem.contains("isn't there any more"), "{problem}");
                assert!(!rig.is_running());
            } else {
                assert!(works(&installed).contains("Sepulkit runs now"));
                assert_eq!(counts(&rig), "0.2.0");
                // The folder of the release isn't needed any more.
                assert_eq!(rig.state().before, []);
                works(&sepulkit(&rig, &["list"]));
            }
        });
    }
}

impl Releases {
    fn update(&self, rig: &Rig, arguments: &[&str]) -> Output {
        let mut command = self.command(rig);
        command.args(arguments).output().unwrap()
    }

    fn command(&self, rig: &Rig) -> Command {
        let bin = rig.place.folder.join("bin");
        let mut command = rig.command_for(program::path(&bin, program::CLI));
        command.env(PLACE, &self.address).arg("update");
        command
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_changes_to_the_latest_release() {
    let rig = Rig::without_versions();
    works(&install(&rig, &unpacked(&rig, "0.1.0"), &[]));
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.settles("0.1.0").await;
    let releases = Releases::new(&rig).await;
    assert!(fails(&releases.update(&rig, &["--check"])).contains("There's nothing at"));

    releases.publish(&rig, "0.2.0");
    let look = || {
        let output = releases.update(&rig, &["--check", "--json"]);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let news = json!({
        "current": "0.1.0", "latest": "0.2.0", "about": "What's new in 0.2.0.", "isNew": true,
    });
    assert_eq!(look(), news);
    let words = works(&releases.update(&rig, &["--check"]));
    assert!(
        words.contains("Sepulkit 0.2.0 is there. What's new"),
        "{words}"
    );

    // Somebody has changed it on the way.
    let archive = releases
        .folder
        .join(format!("sepulkit-{}.tar.gz", system()));
    let content = fs::read(&archive).unwrap();
    let mut other = content.clone();
    let middle = other.len() / 2;
    other[middle] ^= 1;
    fs::write(&archive, other).unwrap();
    assert!(fails(&releases.update(&rig, &[])).contains("isn't what was published"));
    assert_eq!(counts(&rig), "0.1.0");
    fs::write(&archive, content).unwrap();

    let list = releases.folder.join("latest.json");
    let whole = fs::read_to_string(&list).unwrap();
    fs::write(&list, whole.replace(&system(), "another-system")).unwrap();
    assert!(fails(&releases.update(&rig, &[])).contains("for this computer"));
    fs::write(&list, whole).unwrap();

    // The connection breaks once. And nobody says where Sepulkit is, because it knows that itself.
    releases.break_next();
    let mut update = releases.command(&rig);
    let elsewhere = rig.project().join("elsewhere");
    for variable in ["LOCALAPPDATA", "XDG_DATA_HOME"] {
        update.env(variable, &elsewhere);
    }
    update
        .env_remove("SEPULKIT_FOLDER")
        .env_remove("SEPULKIT_PIPE");
    assert!(works(&update.output().unwrap()).contains("tried again"));
    assert!(!elsewhere.exists());
    client.settles("0.2.0").await;
    assert!(is_complete(&client.ask(&talk, "Are you there?").await));
    assert_eq!(look()["isNew"], false);
    assert!(works(&releases.update(&rig, &[])).contains("the latest version already"));

    // The window shows the last line, so that has to be the reason.
    releases.publish_with(&rig, "0.3.0", Flavour::FailsItsCheck);
    let words = fails(&releases.update(&rig, &[]));
    let last = words.trim().lines().last().unwrap();
    assert!(last.contains("doesn't like this computer"), "{words}");
    assert_eq!(counts(&rig), "0.2.0");
}

/// Something seems wrong with the latest release, so the user goes back, gets it once more to be sure,
/// and goes back again. Nobody expects to land two releases earlier then.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_try_leads_back_to_the_same_release() {
    let rig = Rig::without_versions();
    works(&install(&rig, &unpacked(&rig, "0.6.4"), &[]));
    let mut client = rig.client().await;
    client.settles("0.6.4").await;
    let releases = Releases::new(&rig).await;
    releases.publish(&rig, "0.6.5");
    works(&releases.update(&rig, &[]));
    client.settles("0.6.5").await;
    releases.publish(&rig, "0.7.0");

    for back in [&["0.6.5"][..], &["0.6.5", "0.6.4"]] {
        works(&releases.update(&rig, &[]));
        client.settles("0.7.0").await;
        for number in back {
            let words = works(&sepulkit(&rig, &["versions", "back"]));
            let expected = format!("the version {number} again");
            assert!(words.contains(&expected), "{words}");
            client.settles(number).await;
        }
    }
}
