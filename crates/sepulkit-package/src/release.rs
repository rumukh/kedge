//! What people download: for each system an archive with one folder in it, and a list of all
//! archives. `sepulkit install` reads what's in the folder, and `sepulkit update` the list.
//!
//! The names of the files are the same for all versions, so that a link to the latest one always
//! works.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{Build, Files, licences_of_sepulkit};

/// The oldest C library that a release for Linux works with. Debian 11, Ubuntu 20.04 and Red Hat
/// Enterprise Linux 8 have this one or a later one.
const OLDEST_GLIBC: u32 = 28;

const ARCHIVE: &str = ".tar.gz";

/// A release for one system.
#[derive(Clone, Copy, Debug)]
pub struct Release<'a> {
    /// Such as "0.1.0".
    pub number: &'a str,
    /// What's new, in a few words.
    pub about: Option<&'a str>,
    /// The commit that it was built from.
    pub commit: Option<&'a str>,
    /// In the words of Rust, such as `linux-x86_64`.
    pub system: &'a str,
    pub files: &'a Files,
}

impl Release<'_> {
    /// Puts all files into a folder of their own in this one. Returns that.
    pub fn write(&self, to: &Path) -> Result<PathBuf, String> {
        let folder = to.join(format!("sepulkit-{}", self.system));
        self.fill(&folder)
            .map_err(|problem| format!("{}: {problem}", folder.display()))?;
        Ok(folder)
    }

    fn fill(&self, folder: &Path) -> io::Result<()> {
        if folder.exists() {
            fs::remove_dir_all(folder)?;
        }
        let mut hashes = BTreeMap::new();
        for (name, from) in self.files {
            let to = folder.join(name);
            fs::create_dir_all(to.parent().unwrap_or(folder))?;
            fs::copy(from, &to)?;
            hashes.insert(name, hash(&to)?);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        // The same as in `sepulkit_supervisor::version`.
        let about = json!({
            "name": self.number,
            "number": self.number,
            "isRelease": true,
            "about": self.about,
            "commit": self.commit,
            "built": now.map_or(0, |now| now.as_millis() as u64),
            "files": hashes,
        });
        let about = serde_json::to_vec_pretty(&about)?;
        fs::write(folder.join("version.json"), about)?;
        let words = match self.system.starts_with("windows") {
            true => FOR_WINDOWS,
            false => FOR_OTHERS,
        };
        fs::write(folder.join("README.txt"), words)
    }
}

const FOR_WINDOWS: &str = "\
To install Sepulkit, open a terminal in this folder:

    .\\sepulkit install

It goes into %LOCALAPPDATA%\\Sepulkit. After that, you don't need this folder any more. The programs that
stay in the same place are in %LOCALAPPDATA%\\Sepulkit\\bin, such as sepulkit-desktop.exe for the window.

The installer, sepulkit-...-setup.exe, does all of this for you. It also adds Sepulkit to the Start menu.
";

const FOR_OTHERS: &str = "\
To install Sepulkit, run this in a terminal in this folder:

    ./sepulkit install

It goes into ~/.local/share/sepulkit, and `sepulkit` into ~/.local/bin. After that, you don't need this
folder any more. https://github.com/rumukh/sepulkit/blob/main/docs/server.md says how it goes on.
";

/// Makes an archive of a folder, next to it. Returns that.
pub fn pack(folder: &Path, compression: Compression) -> Result<PathBuf, String> {
    let name = folder.file_name().unwrap_or_default();
    let mut path = folder.as_os_str().to_owned();
    path.push(ARCHIVE);
    let path = PathBuf::from(path);
    let write = || -> io::Result<()> {
        let file = GzEncoder::new(File::create(&path)?, compression);
        let mut archive = tar::Builder::new(file);
        // Nobody has to know who has built it, and when.
        archive.mode(tar::HeaderMode::Deterministic);
        archive.append_dir_all(name, folder)?;
        archive.into_inner()?.finish()?.sync_all()
    };
    write().map_err(|problem| format!("{}: {problem}", path.display()))?;
    Ok(path)
}

/// Writes down what's in a folder with everything that people can download: `release.json` for
/// `sepulkit update`, and `SHA256SUMS` for people.
pub fn list(folder: &Path, number: &str, about: Option<&str>) -> Result<(), String> {
    let list = || -> io::Result<()> {
        let mut archives = BTreeMap::new();
        let mut sums = String::new();
        let mut names: Vec<_> = fs::read_dir(folder)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<_>>()?;
        names.retain(|name| folder.join(name).is_file() && name != SUMS && name != LIST);
        names.sort();
        for name in names {
            let hash = hash(&folder.join(&name))?;
            sums += &format!("{hash}  {name}\n");
            let system = name.strip_prefix("sepulkit-");
            if let Some(system) = system.and_then(|it| it.strip_suffix(ARCHIVE)) {
                let size = fs::metadata(folder.join(&name))?.len();
                let archive = json!({ "name": name, "size": size, "sha256": hash });
                archives.insert(system.to_owned(), archive);
            }
        }
        if archives.is_empty() {
            return Err(io::Error::other("there's no archive of Sepulkit"));
        }
        let about = json!({ "number": number, "about": about, "archives": archives });
        fs::write(folder.join(LIST), serde_json::to_vec_pretty(&about)?)?;
        fs::write(folder.join(SUMS), sums)
    };
    list().map_err(|problem| format!("{}: {problem}", folder.display()))
}

const LIST: &str = "release.json";
const SUMS: &str = "SHA256SUMS";

/// Builds a release and puts it into a folder, with an archive of it. Returns the folder of the
/// release.
pub fn make(
    target: &str,
    number: &str,
    about: Option<&str>,
    commit: Option<&str>,
    to: &Path,
) -> Result<PathBuf, String> {
    let mut words = target.split('-');
    let architecture = words.next().unwrap_or_default();
    let is_for_windows = words.any(|word| word == "windows");
    let system = match is_for_windows {
        true => "windows",
        false => "linux",
    };
    let build = Build {
        target: Some(target),
        profile: "release",
        // Everywhere else, nobody works with its window yet.
        has_desktop: is_for_windows,
        is_locked: true,
    };
    let mut files = build.run()?;
    for (name, path) in &files {
        check_needs(path).map_err(|problem| format!("{name} {problem}"))?;
    }
    fs::create_dir_all(to).map_err(|problem| format!("{}: {problem}", to.display()))?;
    let licences = to.join(format!("licences-{system}.txt"));
    let text = format!(
        "This is Sepulkit {number}, https://github.com/rumukh/sepulkit. Below is everything that its \
         programs are made of,\nand then the licences of all that. The licences of `rg` are in \
         tools/ripgrep-licences.txt.\n\n{}",
        licences_of_sepulkit(target, build.has_desktop)?
    );
    fs::write(&licences, text).map_err(|problem| format!("{}: {problem}", licences.display()))?;
    files.insert("licences.txt".into(), licences.clone());
    let release = Release {
        number,
        about,
        commit,
        system: &format!("{system}-{architecture}"),
        files: &files,
    };
    let folder = release.write(to)?;
    let _ = fs::remove_file(licences);
    pack(&folder, Compression::best())?;
    Ok(folder)
}

/// Whether a program works on every computer that we promise. The names of the libraries that it
/// needs are plain text in there.
fn check_needs(program: &Path) -> Result<(), String> {
    let content = fs::read(program).map_err(|problem| problem.to_string())?;
    let mut text = content.split(|byte| !byte.is_ascii_graphic());
    let is_runtime = |word: &[u8]| {
        let word = word.to_ascii_lowercase();
        word.ends_with(b".dll") && (word.starts_with(b"vcruntime") || word.starts_with(b"msvcp"))
    };
    if text.clone().any(is_runtime) {
        return Err("needs the runtime of Visual C++, which many computers don't have".into());
    }
    let glibc = |word: &[u8]| {
        let version = word.strip_prefix(b"GLIBC_2.")?;
        let version = version.split(|byte| *byte == b'.').next()?;
        std::str::from_utf8(version).ok()?.parse::<u32>().ok()
    };
    let newest = text.by_ref().filter_map(glibc).max().unwrap_or(0);
    match newest <= OLDEST_GLIBC {
        true => Ok(()),
        false => Err(format!(
            "needs glibc 2.{newest}, and has to work with 2.{OLDEST_GLIBC}"
        )),
    }
}

fn hash(path: &Path) -> io::Result<String> {
    let mut hasher = Hasher(Sha256::new());
    io::copy(&mut File::open(path)?, &mut hasher)?;
    let hash = hasher.0.finalize();
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

struct Hasher(Sha256);

impl Write for Hasher {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_needs_too_much_is_no_release() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("program");
        let check = |content: &[u8]| {
            fs::write(&program, content).unwrap();
            check_needs(&program)
        };
        assert_eq!(
            check(b"\0KERNEL32.dll\0\x01GLIBC_2.17\0GLIBC_2.2.5\0"),
            Ok(())
        );
        assert!(check(b"\0KERNEL32.dll\0VCRUNTIME140.dll\0").is_err());
        assert!(
            check(b"\0GLIBC_2.4\0GLIBC_2.39\0")
                .unwrap_err()
                .contains("2.39")
        );
    }
}
