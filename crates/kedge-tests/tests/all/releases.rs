//! How Kedge gets onto a computer, and from one release to the next. CI does the same with real
//! releases on computers that have never seen Kedge, see `.github/workflows/release.yml`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use kedge_package::release::{self, Release};
use kedge_supervisor::{state::Version, version::program};
use kedge_tests::{
    Flavour,
    script::{call, prompt, say},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::rig::{CLI, HOST, LAUNCHER, PROBE, Rig, SUPERVISOR, is_complete};

/// What somebody has who has unpacked this release.
fn unpacked(rig: &Rig, number: &str) -> PathBuf {
    let licences = rig.project().join("licences.txt");
    // So that no two of them are the same.
    fs::write(&licences, format!("The licences of Kedge {number}")).unwrap();
    let launcher = format!("bin/{}", program::file_name(program::CLI));
    let files = [
        (program::file_name(program::CLI), CLI),
        (program::file_name(program::HOST), HOST),
        (program::file_name(program::SUPERVISOR), SUPERVISOR),
        (program::file_name("kedge-test-probe"), PROBE),
        (launcher, LAUNCHER),
        ("licences.txt".into(), licences.to_str().unwrap()),
    ];
    let release = Release {
        number,
        about: Some(&format!("What's new in {number}.")),
        commit: None,
        system: &system(),
        files: &files.map(|(name, path)| (name, path.into())).into(),
    };
    release.write(&rig.project()).unwrap()
}

fn system() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn run(rig: &Rig, program: &Path, arguments: &[&str]) -> Output {
    let mut command = rig.command_for(program);
    command.args(arguments).output().unwrap()
}

fn install(rig: &Rig, release: &Path, arguments: &[&str]) -> Output {
    let kedge = program::path(release, program::CLI);
    run(rig, &kedge, &[&["install"], arguments].concat())
}

/// The path that never changes.
fn kedge(rig: &Rig, arguments: &[&str]) -> Output {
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

#[tokio::test(flavor = "multi_thread")]
async fn a_release_is_installed_from_its_folder() {
    let rig = Rig::without_versions();
    let first = unpacked(&rig, "0.2.0");
    let damaged = first.join("licences.txt");
    let licences = fs::read(&damaged).unwrap();
    fs::write(&damaged, "Something else").unwrap();
    assert!(fails(&install(&rig, &first, &[])).contains("licences.txt is damaged"));
    fs::write(&damaged, licences).unwrap();
    assert!(works(&install(&rig, &first, &[])).contains("Kedge runs now"));
    assert_eq!(counts(&rig), "0.2.0");
    let listed = works(&kedge(&rig, &["versions"]));
    assert!(
        listed.contains("0.2.0") && listed.contains("a release"),
        "{listed}"
    );
    assert!(works(&install(&rig, &first, &[])).contains("nothing has changed"));

    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // Whoever takes the wrong one from the folder with all downloads.
    let earlier = unpacked(&rig, "0.1.0");
    assert!(fails(&install(&rig, &earlier, &[])).contains("later than 0.1.0"));
    assert_eq!(counts(&rig), "0.2.0");
    let later = unpacked(&rig, "0.10.0");
    works(&install(&rig, &later, &[]));
    client.settles("0.10.0").await;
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

/// Whoever doesn't want Kedge any more gets rid of it, whatever it's doing. What they've done with
/// it only goes if they say so.
#[tokio::test(flavor = "multi_thread")]
async fn kedge_can_be_removed_while_it_works() {
    for with_data in [false, true] {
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
        fs::write(rig.place.folder.join("notes.txt"), "Not from Kedge").unwrap();

        // Without an answer, nothing happens.
        assert!(fails(&kedge(&rig, &["uninstall"])).contains("Nothing has changed"));
        assert!(rig.is_running());
        let arguments: &[&str] = match with_data {
            true => &["uninstall", "--yes", "--with-data"],
            false => &["uninstall", "--yes"],
        };
        works(&kedge(&rig, arguments));
        assert!(!wait.wait().unwrap().success());
        assert!(!rig.is_running());
        let left = fs::read_dir(&rig.place.folder).unwrap();
        let left = left.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut left: Vec<_> = left.collect();
        left.sort();
        // The test's own ones.
        left.retain(|name| {
            !["hosts.txt", "ledger.txt", "long.hold", "requests.jsonl"].contains(&&**name)
        });
        // On Windows, the programs that do this can't delete themselves.
        left.retain(|name| !cfg!(windows) || !["bin", "versions"].contains(&&**name));
        if with_data {
            assert_eq!(left, ["notes.txt"]);
            continue;
        }
        let is_there = |name: &str| left.iter().any(|it| it == name);
        assert!(
            ["sessions", "device-key", "notes.txt"]
                .iter()
                .all(|it| is_there(it))
        );
        assert!(!is_there("logs") && !is_there("lock"), "{left:?}");
        // It's back as it was.
        works(&install(&rig, &release, &[]));
        let mut client = rig.client().await;
        client.open(&talk, None).await;
        assert!(client.chat(&talk).turns.iter().any(is_complete));
    }
}

/// Where the latest release is, for a test.
struct Releases {
    folder: PathBuf,
    address: String,
    /// So many of the next downloads end too early.
    bad: Arc<AtomicUsize>,
}

impl Releases {
    async fn new(rig: &Rig) -> Self {
        let folder = rig.project().join("releases");
        fs::create_dir(&folder).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let bad = Arc::new(AtomicUsize::new(0));
        let (files, is_bad) = (folder.clone(), bad.clone());
        tokio::spawn(async move {
            loop {
                let (mut visitor, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let size = visitor.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..size]).into_owned();
                let name = request.split_whitespace().nth(1).unwrap_or_default();
                let (code, mut content) = match fs::read(files.join(name.trim_start_matches('/'))) {
                    Ok(content) => ("200 OK", content),
                    Err(_) => ("404 Not Found", Vec::new()),
                };
                let length = content.len();
                let is_archive = name.ends_with(".tar.gz");
                if is_archive && is_bad.load(Ordering::SeqCst) > 0 {
                    is_bad.fetch_sub(1, Ordering::SeqCst);
                    content.truncate(length / 2);
                }
                let head = format!(
                    "HTTP/1.1 {code}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"
                );
                let answer = [head.as_bytes(), &content].concat();
                let _ = visitor.write_all(&answer).await;
            }
        });
        Self {
            folder,
            address,
            bad,
        }
    }

    /// From now on, this is the latest one.
    fn publish(&self, rig: &Rig, number: &str) {
        let release = unpacked(rig, number);
        let archive = release::pack(&release, flate2::Compression::none()).unwrap();
        let name = archive.file_name().unwrap();
        fs::rename(&archive, self.folder.join(name)).unwrap();
        release::list(
            &self.folder,
            number,
            Some(&format!("What's new in {number}.")),
        )
        .unwrap();
    }

    fn update(&self, rig: &Rig, arguments: &[&str]) -> Output {
        let bin = rig.place.folder.join("bin");
        let mut command = rig.command_for(program::path(&bin, program::CLI));
        command.env("KEDGE_RELEASES", &self.address);
        command.arg("update").args(arguments).output().unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn kedge_changes_to_the_latest_release() {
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
        words.contains("Kedge 0.2.0 is there. What's new"),
        "{words}"
    );

    // Somebody has changed it on the way.
    let archive = releases
        .folder
        .join(format!("kedge-0.2.0-{}.tar.gz", system()));
    let content = fs::read(&archive).unwrap();
    let mut other = content.clone();
    let middle = other.len() / 2;
    other[middle] ^= 1;
    fs::write(&archive, other).unwrap();
    assert!(fails(&releases.update(&rig, &[])).contains("isn't what was published"));
    assert_eq!(counts(&rig), "0.1.0");
    fs::write(&archive, content).unwrap();

    let list = releases.folder.join("release.json");
    let whole = fs::read_to_string(&list).unwrap();
    fs::write(&list, whole.replace(&system(), "another-system")).unwrap();
    assert!(fails(&releases.update(&rig, &[])).contains("for this computer"));
    fs::write(&list, whole).unwrap();

    // The connection breaks once.
    releases.bad.store(1, Ordering::SeqCst);
    assert!(works(&releases.update(&rig, &[])).contains("tried again"));
    client.settles("0.2.0").await;
    assert!(is_complete(&client.ask(&talk, "Are you there?").await));
    assert_eq!(look()["isNew"], false);
    assert!(works(&releases.update(&rig, &[])).contains("the latest version already"));
}
