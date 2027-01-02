//! What Claude costs at Anthropic. Anthropic's own list doesn't say it, but everybody may see OpenRouter's list,
//! and its prices for Claude are the same ones.

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use tokio::{sync::Mutex, task::spawn_blocking};

use super::{
    get,
    openrouter::{Entry, entries},
};
use crate::company::OPENROUTER;

/// Nobody asks more often than that, unless there's a new model.
const OLD: Duration = Duration::from_secs(24 * 3600);
const OLD_WITH_NEW_MODELS: Duration = Duration::from_secs(3600);

pub(super) struct PriceList {
    /// Has the last one that was found, for the time when nobody answers.
    file: PathBuf,
    address: String,
    last: Mutex<Option<Arc<Copy>>>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Copy {
    /// In seconds since 1970.
    since: u64,
    models: Vec<Entry>,
}

impl Copy {
    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.models.iter().find(|model| model.name() == name)
    }

    fn is_fresh(&self, names: &[&str]) -> bool {
        let limit = match names.iter().all(|name| self.find(name).is_some()) {
            true => OLD,
            false => OLD_WITH_NEW_MODELS,
        };
        let age = now().checked_sub(self.since);
        age.is_some_and(|age| age < limit.as_secs())
    }
}

impl PriceList {
    /// `server` is another one than OpenRouter's.
    pub fn new(file: PathBuf, server: Option<String>) -> Self {
        let address = server.unwrap_or_else(|| OPENROUTER.address.into());
        Self {
            file,
            address: format!("{address}/api/v1/models?q=claude"),
            last: Mutex::default(),
        }
    }

    /// What's known about Claude's models. `names` are those that somebody wants to know something about.
    pub async fn of_claude(&self, client: &Client, names: &[&str]) -> Option<Arc<Copy>> {
        let mut last = self.last.lock().await;
        if last.is_none() {
            *last = self.read().await;
        }
        if last.as_ref().is_some_and(|last| last.is_fresh(names)) {
            return last.clone();
        }
        let list = get(client, &self.address, &OPENROUTER, None).await;
        match list.and_then(entries) {
            Ok(models) => {
                let copy = Arc::new(Copy {
                    since: now(),
                    models: models.into_iter().filter(Entry::is_claude).collect(),
                });
                let (file, new) = (self.file.clone(), copy.clone());
                let written = spawn_blocking(move || write(&file, &new)).await;
                if let Err(reason) = written.map_err(io::Error::from).flatten() {
                    tracing::warn!(%reason, "couldn't keep the prices");
                }
                *last = Some(copy);
            }
            Err(reason) => tracing::warn!(%reason, "couldn't find out what Claude costs"),
        }
        last.clone()
    }

    async fn read(&self) -> Option<Arc<Copy>> {
        let text = tokio::fs::read(&self.file).await.ok()?;
        let copy = serde_json::from_slice(&text)
            .inspect_err(|reason| tracing::warn!(%reason, "the last prices are unreadable"));
        copy.ok().map(Arc::new)
    }
}

fn write(file: &Path, copy: &Copy) -> io::Result<()> {
    let folder = file.parent().ok_or(io::ErrorKind::NotFound)?;
    let mut new = NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut new, copy)?;
    new.flush()?;
    new.persist(file)?;
    Ok(())
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}
