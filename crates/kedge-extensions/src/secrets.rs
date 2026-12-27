//! Keys and passwords that the user has entered for extensions.
//!
//! Each is for one extension and one server. On Windows they're encrypted for the current user.
//! Elsewhere the file can only be read by the user.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};

#[cfg_attr(windows, path = "secrets/windows.rs")]
#[cfg_attr(unix, path = "secrets/unix.rs")]
mod platform;

/// The file with them, and the one that it's written to first. Nobody else may read these.
pub const FILES: [&str; 2] = ["extension-secrets.json", "extension-secrets.new"];

pub struct Secrets {
    file: PathBuf,
    /// It takes the place of `file` once it's complete.
    unfinished: PathBuf,
    lock: Mutex<()>,
}

/// By extension and then by name.
type Saved = BTreeMap<String, BTreeMap<String, Secret>>;

#[derive(Serialize, Deserialize)]
struct Secret {
    server: String,
    value: String,
}

impl Secrets {
    pub fn new(folder: &Path) -> Self {
        let [file, unfinished] = FILES.map(|name| folder.join(name));
        // From a crash.
        let _ = fs::remove_file(&unfinished);
        Self {
            file,
            unfinished,
            lock: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self) -> io::Result<Saved> {
        match fs::read(&self.file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(error) => Err(error),
        }
    }

    fn write(&self, saved: &Saved) -> io::Result<()> {
        let new = &self.unfinished;
        // It could still be there, with other permissions.
        let _ = fs::remove_file(new);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        platform::only_for_the_user(&mut options);
        let write = || {
            let mut file = options.open(new)?;
            file.write_all(&serde_json::to_vec(saved)?)?;
            file.sync_all()?;
            drop(file);
            fs::rename(new, &self.file)
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(new);
        })
    }

    /// The names of those that there are for this extension and their servers.
    pub fn names(&self, extension: &str) -> Vec<(String, String)> {
        let _lock = self.lock();
        let saved = self.read().unwrap_or_default().remove(extension);
        let names = saved.unwrap_or_default().into_iter();
        names.map(|(name, secret)| (name, secret.server)).collect()
    }

    pub fn get(&self, extension: &str, name: &str, server: &str) -> io::Result<Option<String>> {
        let _lock = self.lock();
        let saved = self.read()?;
        let secret = saved.get(extension).and_then(|all| all.get(name));
        let Some(secret) = secret.filter(|secret| secret.server == server) else {
            return Ok(None);
        };
        let locked = BASE64_STANDARD
            .decode(&secret.value)
            .map_err(io::Error::other)?;
        let value = platform::unlock(&locked)?;
        String::from_utf8(value).map(Some).map_err(io::Error::other)
    }

    /// Without a value, this forgets it.
    pub fn set(
        &self,
        extension: &str,
        name: &str,
        server: &str,
        value: Option<&str>,
    ) -> io::Result<()> {
        let _lock = self.lock();
        let mut saved = self.read()?;
        let all = saved.entry(extension.to_owned()).or_default();
        match value {
            Some(value) => {
                let secret = Secret {
                    server: server.to_owned(),
                    value: BASE64_STANDARD.encode(platform::lock(value.as_bytes())?),
                };
                all.insert(name.to_owned(), secret);
            }
            None => drop(all.remove(name)),
        }
        saved.retain(|_, all| !all.is_empty());
        self.write(&saved)
    }

    /// Forgets everything of an extension.
    pub fn remove(&self, extension: &str) -> io::Result<()> {
        let _lock = self.lock();
        let mut saved = self.read()?;
        match saved.remove(extension) {
            Some(_) => self.write(&saved),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_for_one_extension_and_one_server() {
        let folder = tempfile::tempdir().unwrap();
        let [file, unfinished] = FILES.map(|name| folder.path().join(name));
        let secrets = Secrets::new(folder.path());
        assert_eq!(secrets.get("a", "KEY", "a.example").unwrap(), None);
        let set = |name, value| secrets.set("a", name, "a.example", value).unwrap();
        set("KEY", Some("a synthetic value"));
        set("OTHER", Some("another one"));

        let secrets = Secrets::new(folder.path());
        let get = |extension, name, server| secrets.get(extension, name, server).unwrap();
        assert_eq!(get("a", "KEY", "a.example").unwrap(), "a synthetic value");
        assert_eq!(get("a", "KEY", "b.example"), None);
        assert_eq!(get("b", "KEY", "a.example"), None);
        let expected = ["KEY", "OTHER"].map(|name| (name.to_owned(), "a.example".to_owned()));
        assert_eq!(secrets.names("a"), expected);

        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("a synthetic value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        secrets.set("a", "KEY", "a.example", None).unwrap();
        assert_eq!(get("a", "KEY", "a.example"), None);
        secrets.remove("a").unwrap();
        assert_eq!(secrets.names("a"), []);

        // Nothing stays behind if it can't be saved, or after a crash.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(secrets.write(&Saved::default()).is_err());
        assert!(!unfinished.exists());
        fs::write(&unfinished, "half of it").unwrap();
        Secrets::new(folder.path());
        assert!(!unfinished.exists());
    }
}
