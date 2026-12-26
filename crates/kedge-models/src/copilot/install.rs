//! Gets the official Copilot runtime from GitHub.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use flate2::read::GzDecoder;
use kedge_core::model::{ModelError, ModelErrorKind};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::{io::AsyncWriteExt, task::spawn_blocking};

use super::runtime::program_in;
use crate::error::{error, shorten};

/// The version that this release of Kedge uses. Only ever a stable one, because GitHub may
/// remove the others.
///
/// To change it, take the hashes from `SHA256SUMS.txt` of the new release, and run the tests in
/// `tests/live.rs`.
const VERSION: &str = "1.0.129";

struct Package {
    os: &'static str,
    arch: &'static str,
    /// GitHub's name for the platform.
    platform: &'static str,
    sha256: &'static str,
}

const PACKAGES: [Package; 6] = [
    Package {
        os: "windows",
        arch: "x86_64",
        platform: "win32-x64",
        sha256: "0e787c593bed9f1b25281f23ed5fa6f41a746a9270ab7ddcc0436cd5164775a0",
    },
    Package {
        os: "windows",
        arch: "aarch64",
        platform: "win32-arm64",
        sha256: "ce7771f57ed6b332ddc5d7bed939bf834aac9cbc610ba9a32c11ebef865aa287",
    },
    Package {
        os: "linux",
        arch: "x86_64",
        platform: "linux-x64",
        sha256: "1024a7b2e52576173bb07773a19078d38500110f46d72ec6b167de18020f9e03",
    },
    Package {
        os: "linux",
        arch: "aarch64",
        platform: "linux-arm64",
        sha256: "26510b318f3d260f31f11140ad18b2d6e9f8819e369793cca3c25d1f52c53b58",
    },
    Package {
        os: "macos",
        arch: "aarch64",
        platform: "darwin-arm64",
        sha256: "15b6fb2f3eb38460221dd00d6df40bf6ae4f2f05222039192127a0a698293d94",
    },
    Package {
        os: "macos",
        arch: "x86_64",
        platform: "darwin-x64",
        sha256: "70bbfcd457d91de1ec67417743c6c2f05d4d807f81c8dd944d674cd7333d92bf",
    },
];

/// A runtime that can be downloaded.
struct Download {
    version: &'static str,
    platform: &'static str,
    sha256: String,
    url: String,
}

/// Has the hashes of the files, to find out later whether they're damaged.
const MANIFEST: &str = "files.json";

/// Starts the names of folders that aren't finished yet or not needed any more.
const SCRAP: &str = "scrap-";

/// Returns the program of the runtime. Downloads it first if it isn't in `folder` yet.
pub(super) async fn install(folder: &Path) -> Result<PathBuf, ModelError> {
    let package = PACKAGES
        .iter()
        .find(|package| {
            package.os == std::env::consts::OS && package.arch == std::env::consts::ARCH
        })
        .ok_or_else(|| {
            error(
                ModelErrorKind::Rejected,
                "GitHub has no Copilot runtime for this kind of computer.",
            )
        })?;
    let platform = package.platform;
    let download = Download {
        version: VERSION,
        platform,
        sha256: package.sha256.into(),
        url: format!(
            "https://github.com/github/copilot-cli/releases/download/v{VERSION}/github-copilot-{VERSION}-{platform}.tgz"
        ),
    };
    install_from(folder, download).await
}

async fn install_from(folder: &Path, download: Download) -> Result<PathBuf, ModelError> {
    let target = folder.join(download.version);
    let program = program_in(&target);
    if tokio::fs::try_exists(&program).await.unwrap_or(false) {
        return Ok(program);
    }
    let scrap = blocking({
        let (folder, target) = (folder.to_owned(), target.clone());
        move || {
            fs::create_dir_all(&folder)?;
            // Something has removed the program, for example a virus scanner. If the program is
            // there by now, another Kedge process has just installed it.
            if target.exists() && !program_in(&target).exists() {
                discard(&folder, &target)?;
            }
            remove_old(&folder, SystemTime::now());
            tempfile::Builder::new().prefix(SCRAP).tempdir_in(folder)
        }
    })
    .await?;
    let archive = fetch(&download, scrap.path()).await?;
    blocking(move || {
        unpack(archive, download.platform, &scrap)?;
        match rename(&scrap.path().join("ready"), &target) {
            // Another Kedge process was faster.
            Err(_) if program_in(&target).exists() => Ok(()),
            result => result,
        }
    })
    .await?;
    tracing::info!("the Copilot runtime is installed");
    Ok(program)
}

/// Downloads the archive and checks its hash.
async fn fetch(download: &Download, folder: &Path) -> Result<File, ModelError> {
    tracing::info!(url = download.url, "downloading the Copilot runtime");
    let failed = |reason: reqwest::Error| {
        error(
            ModelErrorKind::Connection,
            format!(
                "Can't download the Copilot runtime from GitHub: {}",
                shorten(&reason.without_url().to_string())
            ),
        )
    };
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("kedge/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(failed)?;
    let mut response = client
        .get(&download.url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(failed)?;

    let path = folder.join("archive.tgz");
    let mut file = tokio::fs::File::create_new(&path).await.map_err(disk)?;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(disk)?;
    }
    file.flush().await.map_err(disk)?;
    if hex(&hash.finalize()) != download.sha256 {
        return Err(error(
            ModelErrorKind::Protocol,
            "The downloaded Copilot runtime isn't the one that GitHub published. Nothing was \
             installed.",
        ));
    }
    File::open(path).map_err(disk)
}

/// Unpacks the few files that are needed into the folder `ready`. The whole package is more than
/// twice as large.
fn unpack(mut archive: File, platform: &str, scrap: &TempDir) -> io::Result<()> {
    let ready = scrap.path().join("ready");
    fs::create_dir(&ready)?;
    let program = program_in(Path::new(""));
    let wanted = [
        Path::new("package/prebuilds").join(platform).join(&program),
        Path::new("package/prebuilds")
            .join(platform)
            .join("runtime.node"),
        PathBuf::from("package/LICENSE.md"),
    ];
    let mut hashes = BTreeMap::new();
    archive.rewind()?;
    let mut archive = tar::Archive::new(GzDecoder::new(io::BufReader::new(archive)));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Some(name) = path.file_name().filter(|_| wanted.contains(&path)) else {
            continue;
        };
        let mut file = File::create_new(ready.join(name))?;
        io::copy(&mut entry, &mut file)?;
        #[cfg(unix)]
        if name == program.as_os_str() {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
        hashes.insert(
            name.to_string_lossy().into_owned(),
            hash_file(&ready.join(name))?,
        );
        if hashes.len() == wanted.len() {
            break;
        }
    }
    if hashes.len() != wanted.len() {
        return Err(io::Error::other("the package lacks some files"));
    }
    fs::write(ready.join(MANIFEST), serde_json::to_vec(&hashes)?)
}

/// Renames a folder. On Windows, that fails while another program is looking into it, such as a
/// virus scanner, so this tries for a few seconds.
pub(super) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..50 {
        match fs::rename(from, to) {
            Err(reason)
                if cfg!(windows)
                    && reason.kind() == io::ErrorKind::PermissionDenied
                    && !to.exists() =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

/// Checks the installed runtime and removes it if it's damaged. Returns whether it was.
pub(super) async fn remove_if_damaged(folder: &Path) -> bool {
    let folder = folder.to_owned();
    let check = blocking(move || {
        let installed = folder.join(VERSION);
        let manifest = fs::read(installed.join(MANIFEST)).unwrap_or_default();
        let manifest: BTreeMap<String, String> =
            serde_json::from_slice(&manifest).unwrap_or_default();
        let is_intact = |(name, hash): (&String, &String)| {
            hash_file(&installed.join(name)).is_ok_and(|found| found == *hash)
        };
        if !manifest.is_empty() && manifest.iter().all(is_intact) {
            return Ok(false);
        }
        discard(&folder, &installed)?;
        Ok(true)
    });
    check.await.unwrap_or(false)
}

/// Removes what earlier downloads left behind, and old versions except for the newest: a previous
/// version of Kedge may come back and need it.
fn remove_old(folder: &Path, now: SystemTime) {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let mut versions = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let changed = entry.metadata().and_then(|data| data.modified());
        let changed = changed.unwrap_or(now);
        if !entry.file_name().to_string_lossy().starts_with(SCRAP) {
            versions.push((changed, path));
        } else if now.duration_since(changed).is_ok_and(|age| age > DAY) {
            let _ = fs::remove_dir_all(path);
        }
    }
    versions.sort();
    versions.pop();
    for (_, path) in versions {
        // Fails if it's still running.
        if let Err(reason) = discard(folder, &path) {
            tracing::debug!(%reason, "an old Copilot runtime is still there");
        }
    }
}

/// Removes a version. It's gone completely or not at all.
fn discard(folder: &Path, version: &Path) -> io::Result<()> {
    let scrap = tempfile::Builder::new().prefix(SCRAP).tempdir_in(folder)?;
    fs::rename(version, scrap.path().join("old"))
}

fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hex(&hash.finalize())),
            count => hash.update(&buffer[..count]),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, ModelError> {
    spawn_blocking(work)
        .await
        .map_err(io::Error::other)
        .flatten()
        .map_err(disk)
}

fn disk(reason: io::Error) -> ModelError {
    error(
        ModelErrorKind::Rejected,
        format!("Can't install the Copilot runtime: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use std::{io::Write, net::TcpListener, thread};

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    const PLATFORM: &str = "test-x64";

    /// A package like GitHub's, with more files than needed.
    fn package() -> Vec<u8> {
        let mut package = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let program = program_in(Path::new("")).display().to_string();
        let binaries = format!("package/prebuilds/{PLATFORM}");
        for path in [
            "package/package.json",
            &format!("{binaries}/{program}"),
            &format!("{binaries}/other.node"),
            &format!("{binaries}/runtime.node"),
            &format!("package/prebuilds/other/{program}"),
            "package/LICENSE.md",
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(path.len() as u64);
            header.set_mode(0o644);
            package
                .append_data(&mut header, path, path.as_bytes())
                .unwrap();
        }
        package.into_inner().unwrap().finish().unwrap()
    }

    /// Offers `package` on this computer. Clients expect it to have `length` bytes.
    fn offer(package: Vec<u8>, length: usize) -> Download {
        let sha256 = hex(&Sha256::digest(&package));
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        thread::spawn(move || {
            for client in server.incoming() {
                let mut client = client.unwrap();
                let _ = client.read(&mut [0; 4096]).unwrap();
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\ncontent-length: {length}\r\n\r\n"
                )
                .unwrap();
                client.write_all(&package).unwrap();
            }
        });
        Download {
            version: VERSION,
            platform: PLATFORM,
            sha256,
            url: format!("http://{address}/package.tgz"),
        }
    }

    fn good() -> Download {
        let package = package();
        let length = package.len();
        offer(package, length)
    }

    fn names(folder: &Path) -> Vec<String> {
        let name = |entry: io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let names = fs::read_dir(folder).unwrap().map(name);
        let mut names: Vec<_> = names.map(|name| name.into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn only_what_is_needed_gets_installed_and_only_once() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();

        let program = install_from(folder, good()).await.unwrap();

        assert_eq!(names(folder), [VERSION]);
        let name = program_in(Path::new("")).display().to_string();
        assert_eq!(
            names(&folder.join(VERSION)),
            ["LICENSE.md", &name, "files.json", "runtime.node"]
        );
        let content = fs::read_to_string(&program).unwrap();
        assert_eq!(content, format!("package/prebuilds/{PLATFORM}/{name}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&program).unwrap().permissions().mode() & 0o777,
                0o755
            );
        }
        let unreachable = Download {
            url: "http://127.0.0.1:1".into(),
            ..good()
        };
        assert_eq!(install_from(folder, unreachable).await.unwrap(), program);
    }

    #[tokio::test]
    async fn nothing_else_gets_installed() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let package = package();
        let length = package.len();
        for (download, kind) in [
            (
                Download {
                    sha256: "0".repeat(64),
                    ..good()
                },
                ModelErrorKind::Protocol,
            ),
            (offer(package, length + 1), ModelErrorKind::Connection),
            (
                Download {
                    url: "http://127.0.0.1:1".into(),
                    ..good()
                },
                ModelErrorKind::Connection,
            ),
        ] {
            let url = download.url.clone();
            let reason = install_from(folder, download).await.unwrap_err();
            assert_eq!(reason.kind, kind, "{url}: {reason}");
            assert!(names(folder).is_empty());
        }
    }

    #[tokio::test]
    async fn two_processes_can_install_at_the_same_time() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for _ in 0..3 {
            let (one, two) =
                tokio::join!(install_from(folder, good()), install_from(folder, good()));
            assert!(one.unwrap() == two.unwrap());
            assert_eq!(names(folder), [VERSION]);
            fs::remove_dir_all(folder.join(VERSION)).unwrap();
        }
    }

    #[tokio::test]
    async fn damaged_files_are_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let program = install_from(folder, good()).await.unwrap();
        assert!(!remove_if_damaged(folder).await);

        fs::write(program.with_file_name("runtime.node"), "something else").unwrap();
        assert!(remove_if_damaged(folder).await);
        assert!(names(folder).is_empty());

        let program = install_from(folder, good()).await.unwrap();
        fs::remove_file(&program).unwrap();
        install_from(folder, good()).await.unwrap();
        assert!(program.exists());
        assert_eq!(names(folder), [VERSION]);
    }

    #[test]
    fn the_last_version_stays_and_what_is_older_goes() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        for name in ["scrap-1", "b", "c", "a"] {
            fs::create_dir(folder.join(name)).unwrap();
            thread::sleep(Duration::from_millis(20));
        }
        let now = SystemTime::now();
        remove_old(folder, now);
        assert_eq!(names(folder), ["a", "scrap-1"]);
        remove_old(folder, now + Duration::from_secs(25 * 60 * 60));
        assert_eq!(names(folder), ["a"]);
    }
}
