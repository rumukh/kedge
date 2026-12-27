//! What the importer has to remember that isn't in any session.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};

/// This is stored, so it may only grow.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Content {
    /// The sessions that the user doesn't want, by the IDs that they have in Copilot.
    left_out: BTreeSet<String>,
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

    pub fn is_left_out(&self, session: &str) -> bool {
        self.content.left_out.contains(session)
    }

    pub fn leave_out(&mut self, session: &str, is_left_out: bool) -> io::Result<()> {
        if self.is_left_out(session) == is_left_out {
            return Ok(());
        }
        let mut content = self.content.clone();
        match is_left_out {
            true => content.left_out.insert(session.to_owned()),
            false => content.left_out.remove(session),
        };
        // Replaced in one step, so that a crash leaves the old one or the new one.
        let new = self.file.with_extension("new");
        let mut file = File::create(&new)?;
        file.write_all(&serde_json::to_vec(&content)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, &self.file)?;
        self.content = content;
        Ok(())
    }
}
