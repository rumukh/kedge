//! The PowerShell for a lock. Only one program from the Store fits into each of them, so whoever just has that
//! PowerShell needs another one: the same from Microsoft's archive. It's downloaded once, when a command needs it.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};

use sha2::{Digest, Sha256};

use crate::process::{
    End, Launch, Limit, Outcome, Progress, Running, Stop, Variables, Watch, is_from_store,
};

/// To take a newer one, get its sizes and hashes from the release. They're in its file `hashes.sha256`.
const VERSION: &str = "7.7.1";

/// For this kind of processor: its name there, the size of the archive, and its hash.
const ARCHIVE: Option<(&str, u64, &str)> = if cfg!(target_arch = "x86_64") {
    Some((
        "x64",
        115_465_936,
        "8f4c3878c8da9a5a599c23294fd585ab3c4269a4ec140cf18b7904cdca132a48",
    ))
} else if cfg!(target_arch = "aarch64") {
    Some((
        "arm64",
        107_954_303,
        "b0717912547d5ec7c1cf02ab61543fe1034ac6d1e91a4bba96d317cab5b9fe42",
    ))
} else {
    None
};

/// Starts the names of folders that aren't finished yet or not needed any more.
const SCRAP: &str = "scrap-";

/// How long a virus scanner may look at new files.
const PATIENCE: Duration = Duration::from_secs(20);

/// The one that fits into a lock and is there already. `usual` runs the commands elsewhere.
pub fn find(usual: &Path, variables: &Variables, folder: &Path) -> Option<PathBuf> {
    let usual = (!is_from_store(usual.as_os_str())).then(|| usual.to_owned());
    let installed = variables
        .get("ProgramFiles")
        .map(|programs| Path::new(programs).join(r"PowerShell\7\pwsh.exe"));
    let own = program_in(&folder.join(VERSION));
    let mut all = usual.into_iter().chain(installed).chain([own]);
    all.find(|program| program.is_file())
}

/// What the user should know while it's downloaded.
pub fn news() -> String {
    let size = ARCHIVE.map_or(0, |(_, size, _)| size / 1_000_000);
    format!(
        "Downloading PowerShell {VERSION} from Microsoft ({size} MB), because the one from the Store can't be locked \
         in. That's only necessary once."
    )
}

/// Gets it. Blocks until it's there or `stop` is fired.
pub fn download(folder: &Path, stop: &Stop) -> io::Result<PathBuf> {
    let (kind, size, hash) = ARCHIVE
        .ok_or_else(|| io::Error::other("there's no PowerShell for this kind of processor"))?;
    let url = format!(
        "https://github.com/PowerShell/PowerShell/releases/download/v{VERSION}/PowerShell-{VERSION}-win-{kind}.zip"
    );
    get(folder, &url, size, hash, stop).map_err(|problem| {
        io::Error::new(
            problem.kind(),
            format!("PowerShell can't be downloaded: {problem}"),
        )
    })
}

fn get(folder: &Path, url: &str, size: u64, hash: &str, stop: &Stop) -> io::Result<PathBuf> {
    fs::create_dir_all(folder)?;
    let scrap = Scrap::new(folder)?;
    let archive = scrap.0.join("archive.zip");
    let text = |path: &Path| path.to_string_lossy().into_owned();
    // Both of these are part of Windows.
    run(
        "curl.exe",
        &[
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--retry",
            "3",
            "--connect-timeout",
            "20",
            // It gives up if nearly nothing has come for a minute.
            "--speed-time",
            "60",
            "--max-filesize",
            &size.to_string(),
            "--output",
            &text(&archive),
            url,
        ],
        stop,
    )?;
    if hash_of(&archive)? != hash {
        return Err(io::Error::other(
            "what came isn't what Microsoft has published",
        ));
    }
    let ready = scrap.0.join("ready");
    fs::create_dir(&ready)?;
    run(
        "tar.exe",
        &["-xf", &text(&archive), "-C", &text(&ready)],
        stop,
    )?;
    let own = folder.join(VERSION);
    let start = Instant::now();
    while let Err(problem) = fs::rename(&ready, &own) {
        if program_in(&own).is_file() {
            // Another command was faster.
            break;
        }
        if start.elapsed() > PATIENCE {
            return Err(problem);
        }
        thread::sleep(Duration::from_millis(100));
    }
    remove_old(folder);
    Ok(program_in(&own))
}

fn hash_of(file: &Path) -> io::Result<String> {
    let mut file = fs::File::open(file)?;
    let (mut hash, mut buffer) = (Sha256::new(), vec![0; 1 << 20]);
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            length => hash.update(&buffer[..length]),
        }
    }
    let hash = hash.finalize();
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn program_in(folder: &Path) -> PathBuf {
    folder.join("pwsh.exe")
}

/// Removes old versions, except for the newest one of them. If the last version of Sepulkit comes back, it needs that.
fn remove_old(folder: &Path) {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let mut old = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let changed = entry.metadata().and_then(|about| about.modified());
        let changed = changed.unwrap_or(SystemTime::UNIX_EPOCH);
        if entry.file_name().to_string_lossy().starts_with(SCRAP) {
            if changed.elapsed().is_ok_and(|age| age > DAY) {
                let _ = fs::remove_dir_all(entry.path());
            }
        } else if entry.file_name() != VERSION {
            old.push((changed, entry.path()));
        }
    }
    old.sort();
    old.pop();
    for (_, version) in old {
        // Somebody may still use it. Then this fails, and nothing in there is gone.
        if let Ok(scrap) = Scrap::new(folder) {
            let _ = fs::rename(version, scrap.0.join("old"));
        }
    }
}

/// A folder that goes when it isn't needed any more.
struct Scrap(PathBuf);

impl Scrap {
    fn new(folder: &Path) -> io::Result<Self> {
        let id = sepulkit_core::id::ExecutionId::new();
        let own = folder.join(format!("{SCRAP}{id}"));
        fs::create_dir(&own)?;
        Ok(Self(own))
    }
}

impl Drop for Scrap {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs a program of Windows.
fn run(name: &str, arguments: &[&str], stop: &Stop) -> io::Result<()> {
    let variables = Variables::own();
    let windows = variables.get("SystemRoot").unwrap_or_default();
    let program = Path::new(windows).join("System32").join(name);
    let running = Running::start(&Launch {
        is_plain: true,
        program: program.as_os_str(),
        arguments: &|_| arguments.iter().map(Into::into).collect(),
        folder: Path::new(windows),
        variables: &variables,
        lock: None,
    })?;
    let watch = Watch {
        limit: &Limit::new(None),
        stop,
        output: &mut |_| {},
        goes_on: None,
        effort: &|_, _| {},
        interests: None,
        talk: None,
        stays: None,
    };
    let ended = running.finish(b"", Duration::ZERO, |_| Progress::Starting, watch)?;
    match ended {
        Outcome::Finished(it) if it.end == End::Exited(0) => Ok(()),
        Outcome::Finished(it) if it.end == End::Stopped => Err(io::ErrorKind::Interrupted.into()),
        // That's where its errors are.
        Outcome::Finished(it) => {
            let said = String::from_utf8_lossy(&it.notes);
            Err(io::Error::other(format!(
                "{name} has failed. {}",
                said.trim()
            )))
        }
        Outcome::Paused(_) => Err(io::Error::other("nobody has waited for it")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_microsoft_has_published_is_unpacked() {
        let folder = tempfile::tempdir().unwrap();
        let [own, packed, archive] = ["own", "packed", "a.zip"].map(|it| folder.path().join(it));
        fs::create_dir(&packed).unwrap();
        fs::write(packed.join("pwsh.exe"), "made up").unwrap();
        let stop = Stop::new().unwrap();
        let text = |path: &Path| path.to_string_lossy().replace('\\', "/");
        let pack = ["-cf", &text(&archive), "-C", &text(&packed), "pwsh.exe"];
        run("tar.exe", &pack, &stop).unwrap();
        let size = fs::metadata(&archive).unwrap().len();
        let url = format!("file:///{}", text(&archive));
        let hash = hash_of(&archive).unwrap();
        let other = hash_of(&packed.join("pwsh.exe")).unwrap();
        let problem = get(&own, &url, size, &other, &stop).unwrap_err();
        assert!(
            problem.to_string().contains("isn't what Microsoft"),
            "{problem}"
        );
        assert_eq!(fs::read_dir(&own).unwrap().count(), 0);
        assert!(get(&own, &url, size, &hash, &stop).unwrap().is_file());
    }
}
