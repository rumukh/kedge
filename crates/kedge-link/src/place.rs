//! Where a host keeps its data, and where its clients find it.

use std::{
    env,
    fs::{self, TryLockError},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// The folder decides the name of the pipe. So hosts with different folders, such as the ones that
/// tests start, never meet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub folder: PathBuf,
    /// The name of a pipe on Windows, the path of a socket elsewhere.
    pub pipe: PathBuf,
}

impl Place {
    /// The usual folder of the current user, unless `KEDGE_FOLDER` or `KEDGE_PIPE` say otherwise.
    pub fn from_env() -> io::Result<Place> {
        let set = |name| env::var_os(name).filter(|value| !value.is_empty());
        let folder = match set("KEDGE_FOLDER") {
            Some(folder) => folder.into(),
            None => usual_folder().ok_or_else(|| {
                io::Error::other(
                    "There's no home folder for Kedge's data. Set KEDGE_FOLDER to a folder.",
                )
            })?,
        };
        let mut place = Place::new(&folder)?;
        if let Some(pipe) = set("KEDGE_PIPE") {
            place.pipe = pipe.into();
        }
        Ok(place)
    }

    /// Creates the folder if it's new.
    pub fn new(folder: &Path) -> io::Result<Place> {
        create(folder)?;
        // One folder can have several names, but it needs one pipe.
        let folder = without_prefix(fs::canonicalize(folder)?);
        let pipe = pipe_for(&folder);
        Ok(Place { folder, pipe })
    }

    pub fn logs(&self) -> PathBuf {
        self.folder.join("logs")
    }

    /// Waits until no host uses the folder. Returns false if that takes too long. Blocks.
    pub fn wait_until_unused(&self, patience: Duration) -> io::Result<bool> {
        // A host keeps this file locked for as long as it lives.
        let lock = match fs::File::open(self.folder.join("lock")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
            lock => lock?,
        };
        let start = Instant::now();
        loop {
            match lock.try_lock_shared() {
                Ok(()) => return Ok(true),
                Err(TryLockError::Error(error)) => return Err(error),
                Err(TryLockError::WouldBlock) if start.elapsed() > patience => return Ok(false),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}

fn usual_folder() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Kedge"))
    } else if cfg!(target_os = "macos") {
        Some(env::home_dir()?.join("Library/Application Support/Kedge"))
    } else {
        let data = match env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
            // The specification says to ignore relative paths.
            Some(data) if data.is_absolute() => data,
            _ => env::home_dir()?.join(".local/share"),
        };
        Some(data.join("kedge"))
    }
}

/// Other users have no business in there.
fn create(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// Windows answers with `\\?\C:\…`, which some programs don't understand.
pub fn without_prefix(path: PathBuf) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path;
    };
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') && rest.len() < 260 => rest.into(),
        _ => path,
    }
}

fn pipe_for(folder: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = folder.to_string_lossy().to_lowercase();
        format!(r"\\.\pipe\kedge-{:016x}", hash(name.as_bytes())).into()
    } else {
        folder.join("host.sock")
    }
}

/// FNV-1a. Unlike the hash in `std`, it stays the same with every version of Rust, so a host and a
/// client that were built at different times agree on the name.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_folder_leads_to_the_same_pipe() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("Data");
        let place = Place::new(&folder).unwrap();

        assert_eq!(
            Place::new(&folder.join("..").join("Data")).unwrap(),
            place,
            "a detour"
        );
        if cfg!(windows) {
            let shouted = folder.to_string_lossy().to_uppercase();
            assert_eq!(Place::new(Path::new(&shouted)).unwrap(), place);
        }
        assert_ne!(
            Place::new(&base.path().join("Other")).unwrap().pipe,
            place.pipe
        );
    }

    #[test]
    fn long_and_network_paths_keep_their_prefix() {
        let plain = |text: &str| without_prefix(PathBuf::from(text));

        assert_eq!(plain(r"\\?\C:\data"), Path::new(r"C:\data"));
        assert_eq!(
            plain(r"\\?\UNC\server\share"),
            Path::new(r"\\?\UNC\server\share")
        );
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        assert_eq!(plain(&long), Path::new(&long));
    }
}
