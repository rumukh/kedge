//! Keys and passwords that the user has entered, for extensions and for models.
//!
//! Each is for one extension, and for one server or one program. On Windows they're encrypted for the
//! current user. Elsewhere the file can only be read by the user.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
};

use base64::{Engine, prelude::BASE64_STANDARD};
use sepulkit_extension_messages::SecretNeed;
use serde::{Deserialize, Serialize};

#[cfg_attr(windows, path = "secrets/windows.rs")]
#[cfg_attr(unix, path = "secrets/unix.rs")]
mod platform;

/// Whether they're plain text in the file.
pub const ARE_PLAIN: bool = platform::ARE_PLAIN;

/// The file with them, and the one that it's written to first. Nobody else may read these.
pub const FILES: [&str; 2] = ["extension-secrets.json", "extension-secrets.new"];

/// The same for the keys of those who have models. They have files of their own, so nothing that an extension does
/// ever comes near them.
pub const KEY_FILES: [&str; 2] = ["source-keys.json", "source-keys.new"];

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
    /// See [`receiver`].
    server: String,
    value: String,
}

impl Secret {
    fn unlock(&self) -> io::Result<String> {
        let locked = BASE64_STANDARD.decode(&self.value);
        let value = platform::unlock(&locked.map_err(io::Error::other)?)?;
        String::from_utf8(value).map_err(io::Error::other)
    }
}

fn read(file: &Path) -> io::Result<Saved> {
    // Somebody may have written a key in there by hand, so nothing repeats what's wrong with it.
    let damaged = |problem: serde_json::Error| {
        io::Error::other(format!(
            "{} is damaged in line {}, column {}",
            file.display(),
            problem.line(),
            problem.column()
        ))
    };
    match fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(damaged),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Saved::default()),
        Err(error) => Err(error),
    }
}

/// Who gets it, as it's in the file. No server looks like a program there.
fn receiver(need: &SecretNeed) -> String {
    match &need.program {
        Some(program) => format!("program: {program}"),
        None => need.server.clone(),
    }
}

impl Secrets {
    pub fn new(folder: &Path) -> Self {
        Self::in_files(folder, FILES)
    }

    /// The ones in [other files](KEY_FILES).
    pub fn in_files(folder: &Path, files: [&str; 2]) -> Self {
        let [file, unfinished] = files.map(|name| folder.join(name));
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

    /// Everything that the user has entered, for somebody who has to recognise it. Another process may be using the
    /// files at the same time. If one of them can't be read any more, the others are still there.
    pub fn all_in(folder: &Path, [file, _]: [&str; 2]) -> io::Result<Vec<String>> {
        let saved = read(&folder.join(file))?;
        let all = saved.iter().flat_map(|(of, all)| {
            all.values().filter_map(move |secret| {
                let complain = |problem: &_| {
                    tracing::warn!(of, %problem, "can't read something that the user has entered");
                };
                secret.unlock().inspect_err(complain).ok()
            })
        });
        Ok(all.collect())
    }

    fn read(&self) -> io::Result<Saved> {
        read(&self.file)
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

    /// The names of those that this extension needs and the user hasn't entered yet.
    pub fn missing(&self, extension: &str, needs: &[SecretNeed]) -> Vec<String> {
        if needs.is_empty() {
            return Vec::new();
        }
        let _lock = self.lock();
        let saved = self.read().unwrap_or_default().remove(extension);
        let saved = saved.unwrap_or_default();
        let is_there = |need: &&SecretNeed| {
            let secret = saved.get(&need.name);
            secret.is_some_and(|secret| secret.server == receiver(need))
        };
        let missing = needs.iter().filter(|need| !is_there(need));
        missing.map(|need| need.name.clone()).collect()
    }

    pub fn get(&self, extension: &str, need: &SecretNeed) -> io::Result<Option<String>> {
        let _lock = self.lock();
        let saved = self.read()?;
        let secret = saved.get(extension).and_then(|all| all.get(&need.name));
        let Some(secret) = secret.filter(|secret| secret.server == receiver(need)) else {
            return Ok(None);
        };
        secret.unlock().map(Some)
    }

    /// Without a value, this forgets it.
    pub fn set(&self, extension: &str, need: &SecretNeed, value: Option<&str>) -> io::Result<()> {
        let _lock = self.lock();
        let mut saved = self.read()?;
        let all = saved.entry(extension.to_owned()).or_default();
        match value {
            Some(value) => {
                let secret = Secret {
                    server: receiver(need),
                    value: BASE64_STANDARD.encode(platform::lock(value.as_bytes())?),
                };
                all.insert(need.name.clone(), secret);
            }
            None => drop(all.remove(&need.name)),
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

    /// The same for all except these. Returns whose there were.
    pub fn remove_others(&self, known: &[&str]) -> io::Result<Vec<String>> {
        let _lock = self.lock();
        let mut saved = self.read()?;
        let others = saved.extract_if(.., |of, _| !known.contains(&of.as_str()));
        let others: Vec<_> = others.map(|(of, _)| of).collect();
        if !others.is_empty() {
            self.write(&saved)?;
        }
        Ok(others)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need(name: &str, server: &str, program: Option<&str>) -> SecretNeed {
        SecretNeed {
            name: name.into(),
            server: server.into(),
            program: program.map(Into::into),
            why: String::new(),
        }
    }

    #[test]
    fn a_secret_is_for_one_extension_and_one_receiver() {
        let folder = tempfile::tempdir().unwrap();
        let [file, unfinished] = FILES.map(|name| folder.path().join(name));
        let secrets = Secrets::new(folder.path());
        let (key, other) = (
            need("KEY", "a.example", None),
            need("OTHER", "", Some("gh")),
        );
        assert_eq!(secrets.get("a", &key).unwrap(), None);
        let set = |need, value| secrets.set("a", need, value).unwrap();
        set(&key, Some("a synthetic value"));
        set(&other, Some("another one"));

        let mut all = Secrets::all_in(folder.path(), FILES).unwrap();
        all.sort();
        assert_eq!(all, ["a synthetic value", "another one"]);
        assert_eq!(Secrets::all_in(folder.path(), KEY_FILES).unwrap(), [""; 0]);

        let secrets = Secrets::new(folder.path());
        let get = |extension, need| secrets.get(extension, need).unwrap();
        assert_eq!(get("a", &key).unwrap(), "a synthetic value");
        assert_eq!(get("a", &other).unwrap(), "another one");
        assert_eq!(get("b", &key), None);
        // A program and a server can have the same name.
        let others = [
            need("KEY", "b.example", None),
            need("KEY", "", Some("a.example")),
            need("OTHER", "gh", None),
            need("OTHER", "", Some("gh api")),
        ];
        assert!(others.iter().all(|it| get("a", it).is_none()));
        let missing = |needs: &[SecretNeed]| secrets.missing("a", needs);
        assert_eq!(missing(&[key.clone(), other.clone()]), [""; 0]);
        assert_eq!(missing(&others), ["KEY", "KEY", "OTHER", "OTHER"]);

        let text = fs::read_to_string(&file).unwrap();
        assert!(!text.contains("a synthetic value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        secrets.set("a", &key, None).unwrap();
        assert_eq!(get("a", &key), None);
        secrets.set("b", &key, Some("of b")).unwrap();
        secrets.set("c", &key, Some("of c")).unwrap();
        let others = || secrets.remove_others(&["a", "c", "d"]).unwrap();
        assert_eq!((others(), others()), (vec!["b".to_owned()], Vec::new()));
        assert_eq!(
            (get("b", &key), get("c", &key)),
            (None, Some("of c".into()))
        );
        secrets.remove("c").unwrap();
        secrets.remove("a").unwrap();
        assert_eq!(get("a", &other), None);

        // One of them is broken, for example because the folder is from another computer. The others still count.
        set(&key, Some("a synthetic value"));
        set(&other, Some("another one"));
        let mut saved = secrets.read().unwrap();
        let broken = saved.get_mut("a").unwrap().get_mut("OTHER").unwrap();
        broken.value = "?".into();
        secrets.write(&saved).unwrap();
        assert!(secrets.get("a", &other).is_err());
        let all = Secrets::all_in(folder.path(), FILES).unwrap();
        assert_eq!(all, ["a synthetic value"]);

        // Somebody has changed the file by hand, and what they've done wrong can be the key itself.
        let by_hand = r#"{"a": {"KEY": "a synthetic value"}}"#;
        fs::write(&file, by_hand).unwrap();
        let problem = Secrets::all_in(folder.path(), FILES).unwrap_err();
        let problem = problem.to_string();
        assert!(
            problem.contains("is damaged in line 1") && !problem.contains("synthetic"),
            "{problem}"
        );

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
