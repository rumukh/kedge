//! One path for the hosts of all versions, on Windows.
//!
//! Other devices connect to the host, and Windows' firewall only lets them if an administrator has
//! agreed to that. It knows the host by its path. If each version had its own, Windows would ask
//! again after every change. Until somebody answers, nobody could reach this computer, and whoever
//! works from another device is the last one who could do that.
//!
//! So the host of the version that starts gets a second name, which is always the same. All other
//! programs of its version stay where they are.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, PoisonError},
};

use same_file::is_same_file;
use sepulkit_link::place::{HOST_FOLDER, VERSIONS};

use crate::{files::retry, message::VERSION_FOLDER};

/// The end of the name of a host that has made room for the next one.
const OLD: &str = ".old";

/// Calls `start` with the path from which this host should start. No other version gets it before
/// that returns. Blocks.
pub fn start_from<T>(sepulkit: &Path, host: &Path, start: impl FnOnce(&Path) -> T) -> T {
    static BUSY: Mutex<()> = Mutex::new(());
    if !host.starts_with(sepulkit.join(VERSIONS)) {
        // It runs where it was built, and that's the same path each time.
        return start(host);
    }
    let _guard = BUSY.lock().unwrap_or_else(PoisonError::into_inner);
    match prepare(&sepulkit.join(HOST_FOLDER), host) {
        Ok(path) => start(&path),
        Err(error) => {
            // Everything works from there, too. Only the firewall may not know it.
            tracing::warn!(%error, "this host starts from the folder of its version");
            start(host)
        }
    }
}

fn prepare(folder: &Path, host: &Path) -> io::Result<PathBuf> {
    let path = folder.join(host.file_name().unwrap_or_default());
    if is_same_file(&path, host).unwrap_or(false) {
        return Ok(path);
    }
    fs::create_dir_all(folder)?;
    for old in fs::read_dir(folder)?.flatten() {
        if old.file_name().to_string_lossy().ends_with(OLD) {
            // Those that are still running stay until the next time.
            let _ = fs::remove_file(old.path());
        }
    }
    if path.exists() {
        // Nobody can delete or replace a program that's running, but it can get another name.
        let names = (1..).map(|number| format!("{}-{number}{OLD}", path.display()));
        let mut free = names
            .map(PathBuf::from)
            .filter(|name| fs::symlink_metadata(name).is_err());
        let old = free.next().unwrap_or_default();
        retry(|| fs::rename(&path, &old))?;
        let _ = fs::remove_file(&old);
    }
    retry(|| fs::hard_link(host, &path))?;
    Ok(path)
}

/// The folder of the version that this host belongs to, if `own` is the one that all of them share.
pub fn version_folder(own: &Path) -> Option<PathBuf> {
    // The host takes it out of its environment, because it's not for the programs that it starts.
    static FOLDER: OnceLock<Option<PathBuf>> = OnceLock::new();
    if !own.ends_with(HOST_FOLDER) {
        return None;
    }
    let find = || env::var_os(VERSION_FOLDER).map(PathBuf::from);
    FOLDER.get_or_init(find).clone()
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    #[test]
    fn hosts_of_all_versions_start_from_the_same_path() {
        let sepulkit = tempfile::tempdir().unwrap();
        let version = |name: &str| {
            let folder = sepulkit.path().join(VERSIONS).join(name);
            fs::create_dir_all(&folder).unwrap();
            // Something that can run, and different each time.
            let host = folder.join("sepulkit-host.exe");
            let ping = PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32/ping.exe");
            let mut program = fs::read(ping).unwrap();
            program.extend(name.bytes());
            fs::write(&host, program).unwrap();
            host
        };
        let names = || {
            let all = fs::read_dir(sepulkit.path().join(HOST_FOLDER)).unwrap();
            let mut all: Vec<_> = all.map(|it| it.unwrap().file_name()).collect();
            all.sort();
            all
        };
        let run = |path: &Path| {
            let mut ping = Command::new(path);
            ping.args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null());
            (path.to_owned(), ping.spawn().unwrap())
        };
        let [first, second] = ["first", "second"].map(version);

        let (path, mut old) = start_from(sepulkit.path(), &first, run);
        assert_eq!(path, sepulkit.path().join("host/sepulkit-host.exe"));
        assert!(is_same_file(&path, &first).unwrap());
        // It crashes and starts again.
        assert_eq!(start_from(sepulkit.path(), &first, Path::to_owned), path);

        // The next version comes while this one still works.
        let (next, mut new) = start_from(sepulkit.path(), &second, run);
        assert_eq!(next, path);
        assert!(is_same_file(&path, &second).unwrap());
        // Not every Windows deletes a name of a program that's running.
        assert!(names().len() <= 2);
        assert!(old.try_wait().unwrap().is_none());

        // And back, when the first one has ended.
        old.kill().unwrap();
        old.wait().unwrap();
        assert_eq!(start_from(sepulkit.path(), &first, Path::to_owned), path);
        assert!(is_same_file(&path, &first).unwrap());
        new.kill().unwrap();
        new.wait().unwrap();
        assert_eq!(start_from(sepulkit.path(), &second, Path::to_owned), path);
        assert_eq!(names(), ["sepulkit-host.exe"]);
        assert!(first.is_file() && second.is_file());

        // If something is in the way, it starts all the same.
        fs::remove_file(&path).unwrap();
        fs::create_dir_all(path.join("something")).unwrap();
        let _held = fs::File::create(path.join("something/open")).unwrap();
        assert_eq!(start_from(sepulkit.path(), &first, Path::to_owned), first);
        // A build that runs where it was built stays there.
        let built = sepulkit.path().join("target/sepulkit-host.exe");
        assert_eq!(start_from(sepulkit.path(), &built, Path::to_owned), built);
    }
}
