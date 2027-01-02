//! What the importer has to remember that isn't in any session.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// This is stored, so it may only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    /// The sessions that the user doesn't want, by the IDs that they have in Copilot. If Sepulkit has
    /// several [copies](crate::Source::copy), this is the newest one that isn't wanted.
    left_out: BTreeMap<String, u32>,
}

pub(crate) struct Memory {
    file: PathBuf,
    content: Content,
}

impl Memory {
    pub fn open(file: PathBuf) -> io::Result<Self> {
        let content = match fs::read(&file) {
            Ok(content) => serde_json::from_slice(&content).unwrap_or_else(|error| {
                tracing::warn!(%error, "couldn't read what was left out");
                Content::default()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Content::default(),
            Err(error) => return Err(error),
        };
        Ok(Self { file, content })
    }

    /// The newest copy of this session that the user doesn't want.
    pub fn left_out(&self, session: &str) -> Option<u32> {
        self.content.left_out.get(session).copied()
    }

    pub fn leave_out(&mut self, session: &str, copy: u32) -> io::Result<()> {
        let mut content = self.content.clone();
        let newest = content.left_out.entry(session.to_owned()).or_default();
        *newest = copy.max(*newest);
        self.save(content)
    }

    /// The user wants all of it again.
    pub fn bring_back(&mut self, session: &str) -> io::Result<()> {
        let mut content = self.content.clone();
        content.left_out.remove(session);
        self.save(content)
    }

    fn save(&mut self, content: Content) -> io::Result<()> {
        if content == self.content {
            return Ok(());
        }
        replace_file(&self.file, &serde_json::to_vec(&content)?)?;
        self.content = content;
        Ok(())
    }
}

/// In one step, so that a crash leaves the old one or the new one.
pub(crate) fn replace_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}
