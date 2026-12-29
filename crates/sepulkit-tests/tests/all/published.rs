//! Releases of Sepulkit that only this test knows.

use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use sepulkit_package::release::{self, Release};
use sepulkit_supervisor::version::program;
use sepulkit_tests::{FLAVOUR, Flavour};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::sleep,
};

use crate::{
    pair::{self, Line},
    rig::{CLI, HOST, LAUNCHER, PROBE, Rig, SUPERVISOR},
};

/// Tells `sepulkit` where releases are.
pub const PLACE: &str = "SEPULKIT_RELEASES";

/// In the folder of a version, and in the one of Sepulkit.
pub static LAUNCHER_NAME: LazyLock<String> =
    LazyLock::new(|| format!("bin/{}", program::file_name(program::CLI)));

pub fn system() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// What somebody has who has unpacked this release.
pub fn unpacked(rig: &Rig, number: &str) -> PathBuf {
    unpacked_with(rig, number, Flavour::Good)
}

fn unpacked_with(rig: &Rig, number: &str, flavour: Flavour) -> PathBuf {
    // So that no two of them are the same.
    let own = rig.project().join(format!("own-{number}"));
    fs::create_dir_all(&own).unwrap();
    let licences = own.join("licences.txt");
    fs::write(&licences, format!("The licences of Sepulkit {number}")).unwrap();
    let launcher = own.join("launcher");
    fs::copy(LAUNCHER, &launcher).unwrap();
    // Nobody reads what comes after the end of a program, except for a Mac.
    if cfg!(not(target_os = "macos")) {
        let mut launcher = fs::File::options().append(true).open(&launcher).unwrap();
        launcher.write_all(number.as_bytes()).unwrap();
    }
    flavour.write(&own).unwrap();
    let own = |name: &str| own.join(name).to_str().unwrap().to_owned();
    let files = [
        (program::file_name(program::CLI), CLI.to_owned()),
        (program::file_name(program::HOST), HOST.to_owned()),
        (
            program::file_name(program::SUPERVISOR),
            SUPERVISOR.to_owned(),
        ),
        (program::file_name("sepulkit-test-probe"), PROBE.to_owned()),
        (LAUNCHER_NAME.clone(), own("launcher")),
        (FLAVOUR.into(), own(FLAVOUR)),
        ("licences.txt".into(), own("licences.txt")),
    ];
    let release = Release {
        number,
        about: Some(&format!("What's new in {number}.")),
        commit: None,
        system: &system(),
        files: &files.map(|(name, path)| (name, path.into())).into(),
    };
    release.write(&rig.project().join(number)).unwrap()
}

/// Where the latest one is.
pub struct Releases {
    pub folder: PathBuf,
    pub address: String,
    downloads: Arc<Downloads>,
}

#[derive(Default)]
struct Downloads {
    all: AtomicUsize,
    /// So many of the next ones end too early.
    bad: AtomicUsize,
    /// They wait before they begin.
    are_held: AtomicBool,
    waiting: AtomicUsize,
}

impl Releases {
    pub async fn new(rig: &Rig) -> Self {
        let folder = rig.project().join("releases");
        fs::create_dir(&folder).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let downloads = Arc::new(Downloads::default());
        let (files, all) = (folder.clone(), downloads.clone());
        tokio::spawn(async move {
            loop {
                let (visitor, _) = listener.accept().await.unwrap();
                tokio::spawn(answer(visitor, files.clone(), all.clone()));
            }
        });
        Self {
            folder,
            address,
            downloads,
        }
    }

    /// From now on, this is the latest one.
    pub fn publish(&self, rig: &Rig, number: &str) {
        self.publish_with(rig, number, Flavour::Good);
    }

    pub fn publish_with(&self, rig: &Rig, number: &str, flavour: Flavour) {
        let release = unpacked_with(rig, number, flavour);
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

    /// How many downloads there were so far.
    pub fn downloads(&self) -> usize {
        self.downloads.all.load(Ordering::SeqCst)
    }

    pub fn break_next(&self) {
        self.downloads.bad.store(1, Ordering::SeqCst);
    }

    pub fn hold(&self, are_held: bool) {
        self.downloads.are_held.store(are_held, Ordering::SeqCst);
    }

    /// Waits until so many downloads are held.
    pub async fn until_waiting(&self, count: usize) {
        while self.downloads.waiting.load(Ordering::SeqCst) != count {
            sleep(Duration::from_millis(10)).await;
        }
    }
}

async fn answer(mut visitor: TcpStream, files: PathBuf, downloads: Arc<Downloads>) {
    let mut request = [0; 4096];
    let size = visitor.read(&mut request).await.unwrap();
    let request = String::from_utf8_lossy(&request[..size]).into_owned();
    let name = request.split_whitespace().nth(1).unwrap_or_default();
    let (code, mut content) = match fs::read(files.join(name.trim_start_matches('/'))) {
        Ok(content) => ("200 OK", content),
        Err(_) => ("404 Not Found", Vec::new()),
    };
    let length = content.len();
    if name.ends_with(".tar.gz") {
        downloads.all.fetch_add(1, Ordering::SeqCst);
        downloads.waiting.fetch_add(1, Ordering::SeqCst);
        let released = async {
            while downloads.are_held.load(Ordering::SeqCst) {
                sleep(Duration::from_millis(10)).await;
            }
        };
        let is_gone = tokio::select! {
            () = released => false,
            _ = visitor.read_u8() => true,
        };
        downloads.waiting.fetch_sub(1, Ordering::SeqCst);
        if is_gone {
            return;
        }
        let bad = &downloads.bad;
        let take = |left: usize| left.checked_sub(1);
        if bad
            .try_update(Ordering::SeqCst, Ordering::SeqCst, take)
            .is_ok()
        {
            content.truncate(length / 2);
        }
    }
    let head = format!("HTTP/1.1 {code}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n");
    let answer = [head.as_bytes(), &content].concat();
    let _ = visitor.write_all(&answer).await;
}

/// A device with the release 0.1.0 that finds later ones here. Others can only reach it through the
/// line.
pub async fn server() -> (Rig, Line, Releases) {
    let server = Rig::without_versions();
    let line = pair::only_way_to(&server, json!({})).await;
    let releases = Releases::new(&server).await;
    let release = unpacked(&server, "0.1.0");
    let mut install = server.command_for(program::path(&release, program::CLI));
    // The host gets it from there.
    install.env(PLACE, &releases.address).arg("install");
    let installed = install.output().unwrap();
    assert!(installed.status.success(), "{installed:?}");
    (server, line, releases)
}
