//! What Claude costs at Anthropic. Anthropic's own list doesn't say it, but everybody may see OpenRouter's list,
//! and its prices for Claude are the same ones.
//!
//! There's always a price, because an automation has to stop at its limit, whatever happens. So whoever can't reach
//! OpenRouter gets those of January 2027. And if a model is too new for every list, it's the one of its predecessor.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::Client;
use sepulkit_core::model::ModelErrorKind;
use serde::{Deserialize, Serialize};
use tokio::{
    sync::Mutex,
    task::spawn_blocking,
    time::{Instant, timeout},
};

use super::{
    Listed, get,
    openrouter::{Entry, entries},
};
use crate::{company::OPENROUTER, error::error};

/// OpenRouter's list of 2 January 2027. The newest model comes first, as in every list.
static KNOWN: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("claude.json")).expect("it's a part of the program")
});

/// Nobody asks more often than that, unless there's a new model, or nobody has answered.
const OLD: Duration = Duration::from_secs(24 * 3600);
const OLD_WITH_NEW_MODELS: Duration = Duration::from_secs(3600);

/// Some networks let nobody through to OpenRouter and don't say so. There are other prices, so nobody waits long.
const PATIENCE: Duration = Duration::from_secs(5);

pub(super) struct PriceList {
    /// Has the last one that was found, for the time when nobody answers.
    file: PathBuf,
    address: String,
    last: Mutex<Last>,
}

#[derive(Default)]
struct Last {
    copy: Option<Arc<Copy>>,
    /// When nobody has answered.
    failed: Option<Instant>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Copy {
    /// In seconds since 1970.
    since: u64,
    models: Vec<Entry>,
}

impl Copy {
    fn all(&self) -> impl Iterator<Item = &Entry> {
        self.models.iter().chain(&*KNOWN)
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.all().find(|model| model.name() == name)
    }

    pub fn price_of(&self, name: &str) -> Listed {
        // `claude-opus-5.6`
        let family = |name: &str| name.split('-').nth(1).map(str::to_owned);
        let newest = || {
            tracing::info!(model = name, "no list says what this model costs yet");
            let mut all = self.all().filter(|it| !it.name().contains(':'));
            all.find(|it| family(it.name()) == family(name))
        };
        let entry = self.find(name).or_else(newest).or(KNOWN.first());
        entry.map(Entry::listed).unwrap_or_default()
    }

    fn is_fresh(&self, names: &[&str]) -> bool {
        let has = |name: &&str| self.models.iter().any(|model| model.name() == *name);
        let limit = match names.iter().all(has) {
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
    pub async fn of_claude(&self, client: &Client, names: &[&str]) -> Arc<Copy> {
        let mut last = self.last.lock().await;
        if last.copy.is_none() {
            last.copy = self.read().await;
        }
        let is_fresh = |copy: &&Arc<Copy>| copy.is_fresh(names);
        if let Some(copy) = last.copy.as_ref().filter(is_fresh) {
            return copy.clone();
        }
        let is_recent = |failed: Instant| failed.elapsed() < OLD_WITH_NEW_MODELS;
        if last.failed.is_some_and(is_recent) {
            return last.copy.clone().unwrap_or_default();
        }
        let list = timeout(PATIENCE, get(client, &self.address, &OPENROUTER, None)).await;
        let silent = |_| error(ModelErrorKind::Connection, "OpenRouter didn't answer.");
        match list.map_err(silent).flatten().and_then(entries) {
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
                last.copy = Some(copy);
            }
            Err(reason) => {
                last.failed = Some(Instant::now());
                tracing::warn!(%reason, "couldn't find out what Claude costs");
            }
        }
        last.copy.clone().unwrap_or_default()
    }

    async fn read(&self) -> Option<Arc<Copy>> {
        let text = tokio::fs::read(&self.file).await.ok()?;
        let copy = serde_json::from_slice(&text)
            .inspect_err(|reason| tracing::warn!(%reason, "the last prices are unreadable"));
        copy.ok().map(Arc::new)
    }
}

/// If two do this in the same moment, nobody can read it, and the next one asks again.
fn write(file: &Path, copy: &Copy) -> io::Result<()> {
    let new = file.with_extension("new");
    fs::write(&new, serde_json::to_vec(copy)?)?;
    fs::rename(new, file)
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_always_has_a_price() {
        for model in &*KNOWN {
            let Listed { prices, .. } = model.listed();
            let prices = [
                prices.input,
                prices.output,
                prices.cached,
                prices.written,
                prices.written_for_an_hour,
            ];
            let has_all = prices.iter().all(|price| price.is_some_and(|it| it > 0.0));
            assert!(has_all, "{}: {prices:?}", model.name());
        }
        let entry = |id: &str, price: &str| {
            let entry = serde_json::json!({ "id": id, "pricing": { "completion": price } });
            serde_json::from_value(entry).unwrap()
        };
        let list = Copy {
            since: 0,
            models: vec![
                entry("anthropic/claude-opus-7:batch", "1"),
                entry("anthropic/claude-opus-7", "2"),
                entry("anthropic/claude-opus-5.6", "3"),
            ],
        };
        for (name, expected) in [
            ("claude-opus-5.6", 3.0),
            ("claude-sonnet-5", 0.00001),
            // No list has these. So it's the last one of the same family, or else the last one at all.
            ("claude-opus-8", 2.0),
            ("claude-haiku-9", 0.0000005),
            ("claude-epic-1", 0.00002),
        ] {
            assert_eq!(list.price_of(name).prices.output, Some(expected), "{name}");
        }
    }
}
