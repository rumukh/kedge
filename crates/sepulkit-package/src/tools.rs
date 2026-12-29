//! The folder `tools`, with programs that agents expect on every computer. So far, that's only
//! ripgrep: models try `rg` first, and Windows has nothing like it.

use std::{
    env,
    error::Error,
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{self, Path},
    thread,
    time::Duration,
};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::{Source, licences};

/// To change it:
///
/// 1. Take the hashes of the archives from the release on GitHub.
/// 2. Run `cargo test -p sepulkit-package -- --ignored`, which says what hashes the programs have.
/// 3. Run `cargo run -p sepulkit-package -- ripgrep-licences`.
const VERSION: &str = "16.0.0";

struct Archive<'a> {
    /// The systems that it's for.
    targets: &'a [&'a str],
    /// The end of its name.
    name: &'a str,
    sha256: &'a str,
    /// The hash of the program in it. With that, a folder can be checked without the archive.
    program_sha256: &'a str,
}

/// The ones for Linux need nothing from the system, so they run on all of them.
const ARCHIVES: [Archive<'static>; 6] = [
    Archive {
        targets: &["x86_64-pc-windows-msvc"],
        name: "x86_64-pc-windows-msvc.zip",
        sha256: "f418ae83e63046a94a7b5f3a44bf3a169f66e689164856ecee02547131c73931",
        program_sha256: "a140ac0ec5346e6aa59e13bdb09f001237632bafcede54c13b885e08efcecf64",
    },
    Archive {
        targets: &["aarch64-pc-windows-msvc"],
        name: "aarch64-pc-windows-msvc.zip",
        sha256: "3302ede09745d33ca2b287bf3c6434c54cb35c3b408a7d3a265939961add5a1a",
        program_sha256: "ce4647f65e8b7470eff4915df928d4a1760b5f6ed0a35e24d3b1e28b5db61eb9",
    },
    Archive {
        targets: &["x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"],
        name: "x86_64-unknown-linux-musl.tar.gz",
        sha256: "54268ab4643c00a290a29b0086066d64b3f56236dd805ec64629a86f9bd29fd0",
        program_sha256: "a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613",
    },
    Archive {
        targets: &["aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl"],
        name: "aarch64-unknown-linux-musl.tar.gz",
        sha256: "374f1886be881e8e8683d7107278f7af1b6017fda75eb97de71f5783f42b0110",
        program_sha256: "f2d163ba909715818890c754b4faef6cff0d67025b503577a4700f8177b8dc12",
    },
    Archive {
        targets: &["aarch64-apple-darwin"],
        name: "aarch64-apple-darwin.tar.gz",
        sha256: "5a145656d5067144001bfce6648767fd3254599aa736f1ffdb7fb907760b8ca1",
        program_sha256: "de3a7aa933fb5f2ddfcbf6043b4276fe59d0df08bc91d9003e64050e834e4b24",
    },
    Archive {
        targets: &["x86_64-apple-darwin"],
        name: "x86_64-apple-darwin.tar.gz",
        sha256: "aa9183b0e0bfac03c5818895ad18b75001c402d230063898abfe5a58cd413caa",
        program_sha256: "dabb6baa856f1c84690d87485618f536d13412fab097057390cce46988832cb4",
    },
];

const LICENCES: &str = include_str!("../ripgrep-licences.txt");
const LICENCES_NAME: &str = "ripgrep-licences.txt";

/// The system of this computer, if there's something for it.
pub fn this_computer() -> Option<&'static str> {
    let os = match env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let mut targets = ARCHIVES.iter().map(|archive| archive.targets[0]);
    targets.find(|target| target.starts_with(env::consts::ARCH) && target.contains(os))
}

/// Makes sure that a folder has the programs for a system. If it does already, nothing happens.
/// Otherwise they come from the network, and nobody ever sees a folder that's only half full.
///
/// This waits for the network, so don't call it from async code.
pub fn fill_tools(target: &str, folder: &Path) -> Result<(), String> {
    let mut archives = ARCHIVES.iter();
    let archive = archives.find(|archive| archive.targets.contains(&target));
    let archive = archive.ok_or_else(|| format!("There's no ripgrep for {target}."))?;
    fill(archive, folder, download)
}

fn fill(
    archive: &Archive,
    folder: &Path,
    download: impl Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    if archive.is_in(folder) {
        return Ok(());
    }
    let failed = |problem: io::Error| format!("Can't fill {}: {problem}", folder.display());
    let folder = path::absolute(folder).map_err(failed)?;
    // All of it is going to be replaced, so this mustn't be a folder that somebody has mixed up.
    if let Some(name) = foreign_file(&folder).map_err(failed)? {
        return Err(format!(
            "{} stays as it is, because it isn't only for this. It has a file {name}.",
            folder.display()
        ));
    }
    let url = archive.url();
    let bytes = download(&url)?;
    if hash(&bytes) != archive.sha256 {
        return Err(format!(
            "{url} isn't the file that it was when Sepulkit chose it."
        ));
    }
    let program = archive.unpack(&bytes).map_err(failed)?;
    let found = hash(&program);
    if found != archive.program_sha256 {
        return Err(format!("The program in {url} has another hash: {found}"));
    }
    match archive.place(&program, &folder) {
        // Someone else has done the same in the meantime.
        Err(_) if archive.is_in(&folder) => Ok(()),
        result => result.map_err(failed),
    }
}

impl Archive<'_> {
    fn url(&self) -> String {
        let name = self.name;
        format!(
            "https://github.com/BurntSushi/ripgrep/releases/download/{VERSION}/ripgrep-{VERSION}-{name}"
        )
    }

    fn is_for_windows(&self) -> bool {
        self.name.ends_with(".zip")
    }

    fn program(&self) -> &'static str {
        if self.is_for_windows() {
            "rg.exe"
        } else {
            "rg"
        }
    }

    /// Whether everything is in this folder.
    fn is_in(&self, folder: &Path) -> bool {
        let program = folder.join(self.program());
        fs::read(&program).is_ok_and(|bytes| hash(&bytes) == self.program_sha256)
            && is_executable(&program)
            && fs::read(folder.join(LICENCES_NAME)).is_ok_and(|text| text == LICENCES.as_bytes())
    }

    /// Returns the program.
    fn unpack(&self, archive: &[u8]) -> io::Result<Vec<u8>> {
        let folder = self
            .name
            .trim_end_matches(".zip")
            .trim_end_matches(".tar.gz");
        let path = format!("ripgrep-{VERSION}-{folder}/{}", self.program());
        let mut program = Vec::new();
        if self.is_for_windows() {
            let mut archive = zip::ZipArchive::new(Cursor::new(archive))?;
            archive.by_name(&path)?.read_to_end(&mut program)?;
            return Ok(program);
        }
        let mut archive = tar::Archive::new(GzDecoder::new(archive));
        for entry in archive.entries()? {
            let mut entry = entry?;
            if entry.path()? == Path::new(&path) {
                entry.read_to_end(&mut program)?;
                return Ok(program);
            }
        }
        Err(io::Error::other(format!(
            "there's no {path} in the archive"
        )))
    }

    /// Makes a complete folder and then puts it in the place of the old one.
    fn place(&self, program: &[u8], folder: &Path) -> io::Result<()> {
        let parent = folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(parent)?;
        let scrap = tempfile::Builder::new()
            .prefix(".tools-")
            .tempdir_in(parent)?;
        let (new, old) = (scrap.path().join("new"), scrap.path().join("old"));
        fs::create_dir(&new)?;
        write(&new.join(self.program()), program)?;
        make_executable(&new.join(self.program()))?;
        write(&new.join(LICENCES_NAME), LICENCES.as_bytes())?;
        if folder.exists() {
            rename(folder, &old)?;
        }
        rename(&new, folder).inspect_err(|_| {
            // It isn't right, but better than nothing.
            let _ = fs::rename(&old, folder);
        })
    }
}

/// A file in a folder that we haven't put there.
fn foreign_file(folder: &Path) -> io::Result<Option<String>> {
    let entries = match fs::read_dir(folder) {
        Err(problem) if problem.kind() == io::ErrorKind::NotFound => return Ok(None),
        entries => entries?,
    };
    for entry in entries {
        let name = entry?.file_name();
        if !["rg", "rg.exe", LICENCES_NAME]
            .iter()
            .any(|own| name == *own)
        {
            return Ok(Some(name.to_string_lossy().into_owned()));
        }
    }
    Ok(None)
}

fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(content)?;
    // Otherwise it could be empty after a power failure, although the folder is there.
    file.sync_all()
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|metadata| metadata.permissions().mode() & 0o111 == 0o111)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(windows)]
fn is_executable(_: &Path) -> bool {
    true
}

#[cfg(windows)]
fn make_executable(_: &Path) -> io::Result<()> {
    Ok(())
}

/// On Windows, a folder can't be moved while somebody looks into it, such as a virus scanner at a new
/// program. So this tries for a few seconds.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for _ in 0..50 {
        match fs::rename(from, to) {
            Err(problem) if cfg!(windows) && problem.kind() == io::ErrorKind::PermissionDenied => {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

fn hash(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let failed = |problem: &dyn Error| {
        // The first one alone mostly says nothing.
        let mut text = format!("Can't download {url}: {problem}");
        let mut cause = problem.source();
        while let Some(problem) = cause {
            text += &format!(": {problem}");
            cause = problem.source();
        }
        text
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|problem| failed(&problem))?;
    let mut attempts = 1;
    loop {
        match runtime.block_on(get(url)) {
            // Networks and servers have bad moments.
            Err(_) if attempts < 3 => {
                thread::sleep(Duration::from_secs(5 * attempts));
                attempts += 1;
            }
            result => return result.map_err(|problem| failed(&problem.without_url())),
        }
    }
}

async fn get(url: &str) -> reqwest::Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("sepulkit/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let response = client.get(url).send().await?.error_for_status()?;
    Ok(response.bytes().await?.into())
}

/// Makes the content of `ripgrep-licences.txt` from the sources of ripgrep. That's done once for each
/// version, so nobody needs those to fill a folder.
pub fn licences_of_ripgrep() -> Result<String, String> {
    let url = format!("https://github.com/BurntSushi/ripgrep/archive/refs/tags/{VERSION}.tar.gz");
    let sources = download(&url)?;
    let folder = tempfile::tempdir().map_err(|problem| problem.to_string())?;
    unpack_all(&sources, folder.path()).map_err(|problem| format!("{url}: {problem}"))?;
    let targets = ARCHIVES.map(|archive| *archive.targets.last().unwrap_or(&""));
    let licences = licences(&[Source {
        manifest: &folder.path().join(format!("ripgrep-{VERSION}/Cargo.toml")),
        programs: &["ripgrep"],
        features: &["pcre2"],
        targets: &targets,
    }])?;
    Ok(format!(
        "`rg` is ripgrep {VERSION}, as it was published on https://github.com/BurntSushi/ripgrep. Sepulkit \
         brings it\nalong, so that agents find it on every computer. This is what it's made of. Some \
         parts are only in\nthe programs for some systems.\n\n{licences}"
    ))
}

/// Without links. Windows can't make them, and the only one leads to a folder that nobody needs.
fn unpack_all(archive: &[u8], folder: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_file() {
            entry.unpack_in(folder)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// An archive like those of ripgrep, and what Sepulkit knows about it.
    fn made(name: &'static str) -> (Vec<u8>, Archive<'static>) {
        let program = if name.ends_with(".zip") {
            "rg.exe"
        } else {
            "rg"
        };
        let folder = name.trim_end_matches(".zip").trim_end_matches(".tar.gz");
        let files = [
            ("doc/rg.1", "a page"),
            (program, "a program"),
            ("README.md", "more"),
        ];
        let files = files.map(|(path, text)| (format!("ripgrep-{VERSION}-{folder}/{path}"), text));
        let bytes = if name.ends_with(".zip") {
            let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for (path, text) in files {
                let options = zip::write::SimpleFileOptions::default();
                archive.start_file(path, options).unwrap();
                archive.write_all(text.as_bytes()).unwrap();
            }
            archive.finish().unwrap().into_inner()
        } else {
            let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let mut archive = tar::Builder::new(gzip);
            for (path, text) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(text.len() as u64);
                header.set_mode(0o644);
                archive
                    .append_data(&mut header, path, text.as_bytes())
                    .unwrap();
            }
            archive.into_inner().unwrap().finish().unwrap()
        };
        let archive = Archive {
            targets: &[],
            name,
            sha256: hash(&bytes).leak(),
            program_sha256: hash(b"a program").leak(),
        };
        (bytes, archive)
    }

    fn names(folder: &Path) -> Vec<String> {
        let names = fs::read_dir(folder).unwrap();
        let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    #[test]
    fn a_folder_is_filled_when_it_has_to_be() {
        for name in ["test.zip", "test.tar.gz"] {
            let (bytes, archive) = made(name);
            let temporary = tempfile::tempdir().unwrap();
            let folder = temporary.path().join("new/tools");
            let downloads = Cell::new(0);
            let fill = || {
                let download = |url: &str| {
                    assert!(url.ends_with(name), "{url}");
                    downloads.set(downloads.get() + 1);
                    Ok(bytes.clone())
                };
                fill(&archive, &folder, download).unwrap();
                assert_eq!(names(&folder), [archive.program(), LICENCES_NAME]);
                let program = fs::read(folder.join(archive.program())).unwrap();
                assert_eq!(program, b"a program");
                assert!(is_executable(&folder.join(archive.program())));
                assert_eq!(names(folder.parent().unwrap()), ["tools"]);
                downloads.get()
            };
            assert_eq!(fill(), 1);
            assert_eq!(fill(), 1, "nothing was missing");
            fs::write(folder.join(archive.program()), "a prog").unwrap();
            assert_eq!(fill(), 2);
            fs::remove_file(folder.join(LICENCES_NAME)).unwrap();
            assert_eq!(fill(), 3);
        }
    }

    #[test]
    fn a_failure_leaves_everything_as_it_was() {
        let (bytes, archive) = made("test.tar.gz");
        let temporary = tempfile::tempdir().unwrap();
        let folder = temporary.path().join("tools");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("rg"), "an old one").unwrap();
        let try_with = |bytes: Result<Vec<u8>, String>| {
            let problem = fill(&archive, &folder, |_| bytes.clone()).unwrap_err();
            assert_eq!(names(temporary.path()), ["tools"]);
            assert_eq!(fs::read(folder.join("rg")).unwrap(), b"an old one");
            problem
        };
        assert_eq!(try_with(Err("No network.".into())), "No network.");
        let problem = try_with(Ok(b"something else".to_vec()));
        assert!(problem.contains("isn't the file"), "{problem}");
        // Whoever has given us this folder has mixed it up with another one.
        fs::write(folder.join("thesis.txt"), "").unwrap();
        let problem = try_with(Ok(bytes));
        assert!(problem.contains("thesis.txt"), "{problem}");
    }

    #[test]
    fn the_licences_are_those_of_this_version() {
        assert!(LICENCES.starts_with(&format!("`rg` is ripgrep {VERSION},")));
    }

    #[test]
    #[ignore = "downloads all archives. Only needed after a change of the version"]
    fn every_archive_has_the_program_that_sepulkit_expects() {
        let problems = ARCHIVES.iter().filter_map(|archive| {
            let folder = tempfile::tempdir().unwrap();
            fill(archive, &folder.path().join("tools"), download).err()
        });
        let problems: Vec<_> = problems.collect();
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
