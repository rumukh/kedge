//! What the host remembers besides the sessions, and what the user can set.

use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use kedge_core::{agent::ModelChoice, model::ModelInfo};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Changed only by the user, and read when the host starts.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The port of the WebSocket for other AHP clients. Without it, there's none.
    pub websocket_port: Option<u16>,
}

impl Settings {
    /// The error is for the user.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let path = folder.join("settings.json");
        read(&path)
            .map(Option::unwrap_or_default)
            .map_err(|error| format!("Can't read {}: {error}.", path.display()))
    }
}

/// Changed only by the host.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub trusted_folders: Vec<PathBuf>,
    /// The model for new sessions.
    pub model: Option<ModelChoice>,
    /// The last known models, so that everything works at once after a start, even offline.
    #[serde(with = "models")]
    pub models: Vec<ModelInfo>,
}

pub struct Remembered {
    path: PathBuf,
    memory: Mutex<Memory>,
}

impl Remembered {
    /// If the file is damaged, it's set aside. Everything in it can be found out or set again.
    pub fn open(folder: &Path) -> Self {
        let path = folder.join("host.json");
        let memory = read(&path).unwrap_or_else(|error| {
            tracing::error!(%error, "host.json is damaged, so the host starts without it");
            let aside = path.with_extension("damaged.json");
            if let Err(error) = fs::rename(&path, aside) {
                tracing::warn!(%error, "couldn't set host.json aside");
            }
            None
        });
        Self {
            path,
            memory: Mutex::new(memory.unwrap_or_default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self) -> Memory {
        self.lock().clone()
    }

    /// Changes and saves it. If saving fails, nothing has changed. Blocks.
    pub fn change(&self, change: impl FnOnce(&mut Memory)) -> io::Result<Memory> {
        let mut memory = self.lock();
        let mut changed = memory.clone();
        change(&mut changed);
        if changed != *memory {
            write(&self.path, &changed)?;
            *memory = changed.clone();
        }
        Ok(changed)
    }

    /// Whether the user trusts this folder or one above it. It has to be written like the ones
    /// from [`real_path`].
    pub fn is_trusted(&self, folder: &Path) -> bool {
        let trusted = &self.lock().trusted_folders;
        trusted.iter().any(|trusted| is_within(folder, trusted))
    }
}

/// The one true spelling of a path, without links. Blocks.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(kedge_link::place::without_prefix)
}

fn is_within(folder: &Path, parent: &Path) -> bool {
    if !cfg!(windows) {
        return folder.starts_with(parent);
    }
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    lower(folder).starts_with(lower(parent))
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        // Some editors on Windows start a file with a mark.
        Ok(text) => Ok(serde_json::from_slice(
            text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text),
        )?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Either the old or the new content is there, whenever the power fails.
fn write(path: &Path, content: &impl Serialize) -> io::Result<()> {
    let unfinished = path.with_extension("new");
    let mut file = fs::File::create(&unfinished)?;
    file.write_all(&serde_json::to_vec_pretty(content)?)?;
    file.sync_all()?;
    drop(file);
    let mut tries = 0;
    loop {
        match fs::rename(&unfinished, path) {
            // A virus scanner or a backup may be looking at it.
            Err(error) if cfg!(windows) && tries < 20 => {
                tracing::debug!(%error, "couldn't replace {}, trying again", path.display());
                tries += 1;
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

mod models {
    use serde::{Deserializer, Serializer};

    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "ModelInfo")]
    struct Info {
        id: String,
        name: String,
        vendor: String,
        max_input_tokens: u64,
        max_output_tokens: u64,
        efforts: Vec<String>,
        accepts_images: bool,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Saved(#[serde(with = "Info")] ModelInfo);

    pub fn serialize<S: Serializer>(models: &[ModelInfo], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(models.iter().cloned().map(Saved))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<ModelInfo>, D::Error> {
        let models = Vec::<Saved>::deserialize(from)?;
        Ok(models.into_iter().map(|Saved(info)| info).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_remembers_across_starts() {
        let folder = tempfile::tempdir().unwrap();
        let trusted = real_path(folder.path()).unwrap();
        let model = ModelInfo {
            id: "m".into(),
            name: "M".into(),
            vendor: "v".into(),
            max_input_tokens: 1,
            max_output_tokens: 2,
            efforts: vec!["low".into()],
            accepts_images: true,
        };
        let remembered = Remembered::open(folder.path());
        assert!(!remembered.is_trusted(&trusted));
        let changed = remembered
            .change(|memory| {
                memory.trusted_folders.push(trusted.clone());
                memory.models.push(model);
            })
            .unwrap();

        let again = Remembered::open(folder.path());
        assert_eq!(again.get(), changed);
        assert!(again.is_trusted(&trusted));
        assert!(again.is_trusted(&trusted.join("src")));
        assert!(!again.is_trusted(trusted.parent().unwrap()));
        let mut sibling = trusted.clone().into_os_string();
        sibling.push("-other");
        assert!(!again.is_trusted(Path::new(&sibling)));
        if cfg!(windows) {
            let shouted = trusted.to_string_lossy().to_uppercase();
            assert!(again.is_trusted(Path::new(&shouted)));
        }
    }

    #[test]
    fn a_damaged_file_doesnt_stop_the_host() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("host.json"), "{").unwrap();

        let remembered = Remembered::open(folder.path());

        assert_eq!(remembered.get(), Memory::default());
        assert!(folder.path().join("host.damaged.json").exists());
        assert!(remembered.change(|memory| memory.model = None).is_ok());
    }

    #[test]
    fn the_user_can_write_settings_by_hand() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(Settings::read(folder.path()), Ok(Settings::default()));

        let path = folder.path().join("settings.json");
        fs::write(&path, "\u{feff}{ \"websocket_port\": 4242 }").unwrap();
        let settings = Settings::read(folder.path()).unwrap();
        assert_eq!(settings.websocket_port, Some(4242));

        fs::write(&path, "{ websocket_port }").unwrap();
        assert!(Settings::read(folder.path()).is_err());
    }
}
