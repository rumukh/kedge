//! Which sessions were being imported when Sepulkit ended.
//!
//! Nobody knows what's in a log. If there was one that Sepulkit can't survive, the import in the
//! background would come to it again after every start, and nobody could use Sepulkit any more. So
//! it leaves those alone in which Sepulkit has ended again and again, until the user wants them.

use std::{collections::BTreeMap, fs, path::PathBuf};

use serde::{Deserialize, Serialize};

/// Shutting down the computer is a reason, too, but hardly so often in the same session.
const MOST: u32 = 3;

/// The next version may be able to do it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    version: String,
    /// How often each has begun without coming to an end, by the IDs that they have in Copilot.
    begun: BTreeMap<String, u32>,
}

pub(crate) struct Attempts {
    file: PathBuf,
    content: Content,
}

impl Attempts {
    pub fn open(file: PathBuf) -> Self {
        let content = fs::read(&file).ok();
        let content = content.and_then(|it| serde_json::from_slice(&it).ok());
        let content = content.filter(|it: &Content| it.version == VERSION);
        Self {
            file,
            content: content.unwrap_or_else(|| Content {
                version: VERSION.into(),
                begun: BTreeMap::new(),
            }),
        }
    }

    /// Whether the next one should only begin if the user wants that.
    pub fn are_enough(&self, session: &str) -> bool {
        let begun = self.content.begun.get(session);
        begun.is_some_and(|begun| *begun >= MOST)
    }

    pub fn begin(&mut self, session: &str) {
        *self.content.begun.entry(session.to_owned()).or_default() += 1;
        self.save();
    }

    /// Sepulkit is still there, whatever has become of it.
    pub fn end(&mut self, session: &str) {
        self.content.begun.remove(session);
        self.save();
    }

    /// Only a crash matters here, and not a power cut. So nobody has to wait for the disk.
    fn save(&self) {
        let content = serde_json::to_vec(&self.content).unwrap_or_default();
        if let Err(error) = fs::write(&self.file, content) {
            tracing::warn!(%error, "couldn't note which session is being imported");
        }
    }
}
