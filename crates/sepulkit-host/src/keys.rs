//! Sources of models for which the user has a key, such as Anthropic: how they're added, tried and removed.
//!
//! Nobody ever gets a key back from the host. It comes in with a request, and then it's in a file of its own that only
//! this user can read, and in the client that talks to the company. Everything that tools return goes through
//! [`Hidden`], so that it isn't there by accident either.
//!
//! No key stays without its source. Nobody would see that it's there, so nobody could remove it.

use std::{io, path::Path, sync::Arc, time::Instant};

use base64::{Engine, prelude::BASE64_STANDARD};
use futures_util::StreamExt;
use sepulkit_core::{
    id::{ExecutionId, GrantId},
    message::{
        AssistantMessage, AssistantPart, Author, Cost, Message, Part, ToolCall, ToolResult,
        UserMessage,
    },
    model::{Expected, MakeWay, ModelInfo, ModelProvider, ModelRequest, ReplyEvent},
    tool::ToolSpec,
};
use sepulkit_extensions::{HAS_PLAIN_SECRETS, KEY_FILES, SecretNeed, Secrets};
use sepulkit_link::{
    extension::ModelSource,
    sources::{KeyPage, SourceOffer, TriedSource},
};
use sepulkit_tools::Hidden;
use serde_json::json;
use tokio::task::spawn_blocking;
use uuid::Uuid;

use crate::{
    host::{Host, not_saved},
    rpc::Fault,
    session::Job,
    settings::AddedSource,
    show,
    sources::{Nobody, Source, Sources},
};

/// Somebody whose models the user can have with a key.
pub struct Offer {
    /// What the IDs of their models start with.
    pub id: String,
    /// For people.
    pub name: String,
    /// Which models they have, in a few words.
    pub about: String,
    pub keys: KeyPage,
    /// Who gets the key. If that's somebody else one day, it doesn't go along.
    pub server: String,
    pub open: Open,
}

/// Returns their models for whoever has this key. The error says what's wrong with it, but nothing of what's in it.
pub type Open = Box<dyn Fn(&str) -> Result<Arc<dyn ModelProvider>, String> + Send + Sync>;

impl Offer {
    fn source(&self, models: Arc<dyn ModelProvider>) -> Source {
        Source::with_key(&self.id, &self.name, &self.keys, models)
    }

    fn show(&self) -> SourceOffer {
        SourceOffer {
            id: self.id.clone(),
            name: self.name.clone(),
            about: self.about.clone(),
            keys: self.keys.clone(),
            is_plain: HAS_PLAIN_SECRETS,
        }
    }
}

/// From now on, nobody sees this key.
fn hide(hidden: &Hidden, key: &str) {
    hidden.add(key);
    // Without the encryption of Windows, that's how it's in the file.
    hidden.add(&BASE64_STANDARD.encode(key));
    // Some programs on Windows write two bytes for each letter.
    hidden.add(&key.chars().flat_map(|it| [it, '\0']).collect::<String>());
}

/// The same for all keys that the user has entered by now, also those that only a newer version can use. Another host
/// may still be at work in this folder. Blocks.
pub fn hide_all(folder: &Path, hidden: &Hidden) {
    match Secrets::all_in(folder, KEY_FILES) {
        Ok(keys) => keys.iter().for_each(|key| hide(hidden, key)),
        Err(error) => tracing::warn!(%error, "can't read the keys for models"),
    }
}

/// Where the keys are.
pub struct Keys(Secrets);

impl Keys {
    pub fn new(folder: &Path) -> Self {
        Self(Secrets::in_files(folder, KEY_FILES))
    }

    fn need(offer: &Offer) -> SecretNeed {
        SecretNeed {
            name: "key".into(),
            server: offer.server.clone(),
            program: None,
            why: String::new(),
        }
    }

    fn get(&self, offer: &Offer) -> io::Result<Option<String>> {
        self.0.get(&offer.id, &Self::need(offer))
    }

    fn set(&self, offer: &Offer, key: Option<&str>) -> io::Result<()> {
        self.0.set(&offer.id, &Self::need(offer), key)
    }

    /// Deletes the keys of all sources except these. There can be one if the last host has died while it was adding its
    /// source. Blocks.
    pub fn delete_others(&self, added: &[AddedSource]) {
        let added: Vec<_> = added.iter().map(|source| &*source.id).collect();
        match self.0.remove_others(&added) {
            Ok(others) if others.is_empty() => {}
            Ok(others) => tracing::info!(?others, "these keys had no source any more"),
            Err(error) => tracing::warn!(%error, "can't look for keys without a source"),
        }
    }
}

/// Opens one that the user has added before. If that doesn't work, it's there all the same and says why.
pub fn open(offers: &[Offer], keys: &Keys, hidden: &Hidden, id: &str) -> Option<Source> {
    let offer = offers.iter().find(|offer| offer.id == id)?;
    let models = match keys.get(offer) {
        Ok(Some(key)) => {
            // When the host began, somebody may just have had the file.
            hide(hidden, &key);
            (offer.open)(&key)
        }
        Ok(None) => Err("its key is gone".into()),
        Err(error) => Err(format!("its key can't be read: {error}")),
    };
    let models = models.unwrap_or_else(|problem| {
        let name = &offer.name;
        tracing::warn!(from = name, problem, "can't ask for models");
        Arc::new(Nobody::without_key(name, &problem))
    });
    Some(offer.source(models))
}

/// Those that the user doesn't have yet.
pub fn left(offers: &[Offer], sources: &Sources) -> Vec<SourceOffer> {
    let known = sources.ids();
    let new = offers.iter().filter(|it| !known.contains(&it.id));
    new.map(Offer::show).collect()
}

impl Host {
    fn offer(&self, id: &str) -> Result<&Offer, Fault> {
        let offer = self.offers.iter().find(|offer| offer.id == id);
        offer.ok_or_else(|| {
            let known: Vec<_> = self.offers.iter().map(|offer| &*offer.id).collect();
            Fault::invalid(match known[..] {
                [] => "This Sepulkit can't have any other source.".into(),
                // It may be the key, in the wrong place.
                _ => format!("That's none of the sources: {}.", known.join(" or ")),
            })
        })
    }

    /// Adds this one, or gives it another key. `by` is who wants that, see
    /// [`Devices::check`](crate::devices::Devices::check).
    pub async fn add_source(
        self: &Arc<Self>,
        id: &str,
        key: &str,
        by: Option<GrantId>,
    ) -> Result<ModelSource, Fault> {
        let offer = self.offer(id)?;
        let key = key.trim();
        let models = (offer.open)(key).map_err(Fault::invalid)?;
        // Nobody else can know whether the key is right.
        let known = models.models().await;
        let known = known.map_err(|error| Fault::invalid(error.message))?;
        let _changing = self.sources.changing.lock().await;
        // Its rights may be gone by now.
        self.devices.check(by)?;
        let (host, name, key) = (self.clone(), offer.id.clone(), key.to_owned());
        let saved = spawn_blocking(move || {
            let offer = host.offer(&name)?;
            // From now on, nothing shows it, also if the rest goes wrong.
            hide(&host.hidden, &key);
            let before = host.keys.get(offer).unwrap_or_default();
            host.keys.set(offer, Some(&key)).map_err(not_saved)?;
            let changed = host.remembered.change(|memory| {
                memory.add_source(&name);
                memory.set_models(Some(&name), known);
            });
            changed.map_err(|error| {
                if let Err(error) = host.keys.set(offer, before.as_deref()) {
                    tracing::warn!(source = name, %error, "its new key stays until the next start");
                }
                not_saved(error)
            })
        });
        saved
            .await
            .map_err(|error| Fault::internal(error.to_string()))??;
        let source = self.sources.put(offer.source(models));
        source.has_answered(source.is_asked(), None);
        tracing::info!(source = id, "the user has added a source of models");
        self.work.spawn(self.clone().follow(source, true));
        self.sources_have_changed();
        let shown = self.sources.show(&self.remembered.get());
        let shown = shown.into_iter().find(|source| source.id == id);
        shown.ok_or_else(|| Fault::internal("It's gone again."))
    }

    /// Its key is gone after this, and nobody gets any of its models any more.
    pub async fn remove_source(
        self: &Arc<Self>,
        id: &str,
        by: Option<GrantId>,
    ) -> Result<(), Fault> {
        let _changing = self.sources.changing.lock().await;
        self.devices.check(by)?;
        let is_there = self.sources.ids().iter().any(|source| source == id);
        let is_added = self
            .remembered
            .get()
            .added_sources
            .iter()
            .any(|it| it.id == id);
        if !is_there || !is_added {
            return Err(no_source());
        }
        let (host, name) = (self.clone(), id.to_owned());
        let removed = spawn_blocking(move || {
            // The key goes first. If this host dies right after that, the source says that it's gone.
            host.keys.0.remove(&name).map_err(not_saved)?;
            let changed = host.remembered.change(|memory| memory.remove_source(&name));
            changed.map_err(not_saved)
        });
        removed
            .await
            .map_err(|error| Fault::internal(error.to_string()))??;
        self.sources.take(id);
        tracing::info!(source = id, "the user has removed a source of models");
        self.sources_have_changed();
        Ok(())
    }

    fn sources_have_changed(&self) {
        self.show_memory();
        self.show_sources();
        // One of them may have a model that's gone now, or that's there again.
        self.sessions.tell_all(|| Job::ModelsChanged);
    }

    /// Whether everything works that an agent needs: one of its models calls a tool and understands what comes back.
    pub async fn try_source(&self, id: &str, by: Option<GrantId>) -> Result<TriedSource, Fault> {
        self.devices.check(by)?;
        let all = self.sources.all();
        let source = all.iter().find(|source| source.id.as_deref() == Some(id));
        let source = source.ok_or_else(no_source)?;
        let fresh = source.models.models().await;
        // Whatever comes of that, the list should say the same.
        source.ask.notify_one();
        let known = fresh.map_err(|error| Fault::internal(error.message))?;
        let model = cheapest(&known).ok_or_else(|| Fault::internal("It has no models."))?;
        let start = Instant::now();
        let tried = try_out(&*source.models, model).await;
        let cost =
            tried.map_err(|problem| Fault::internal(format!("{}: {problem}", model.name)))?;
        Ok(TriedSource {
            model: model.name.clone(),
            millis: u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
            cost: cost.map(show::cost),
        })
    }
}

fn no_source() -> Fault {
    Fault::invalid("There's no such source.")
}

/// Everybody knows Claude and GPT, so if one of those doesn't do what it should, it isn't because of the model.
fn cheapest(known: &[ModelInfo]) -> Option<&ModelInfo> {
    let is_usual = |info: &&ModelInfo| matches!(&*info.vendor, "Anthropic" | "OpenAI");
    let price = |info: &&ModelInfo| info.cache_prices.map_or(u64::MAX, |it| it.forgotten.nanos);
    let usual = known.iter().filter(is_usual).min_by_key(price);
    usual.or_else(|| known.iter().min_by_key(price))
}

/// Returns what it has cost.
async fn try_out(models: &dyn ModelProvider, model: &ModelInfo) -> Result<Option<Cost>, String> {
    /// No model can know it without the tool.
    const SECRET: &str = "47-green-lanterns";
    let question = "Call the tool `look`, and then answer with exactly what it says.";
    let question = Message::User(UserMessage {
        author: Author::User,
        parts: vec![Part::Text(question.into())],
    });
    let mut request = ModelRequest {
        model: model.id.clone(),
        effort: None,
        asked: Vec::new(),
        system: "You only try out whether a connection works. Do exactly what you're told.".into(),
        tools: Arc::new([ToolSpec {
            name: "look".into(),
            description: "Says a few words that nobody else knows.".into(),
            parameters: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
        }]),
        history: vec![Arc::new(question)],
        started_with: 0,
        cache_key: Uuid::new_v4().to_string(),
        max_output_tokens: None,
        once: true,
        short_cache: false,
        expected: Expected::default(),
    };
    let first = whole(models, &request).await?;
    let calls = |reply: &AssistantMessage| -> Vec<ToolCall> {
        let calls = reply.parts.iter().filter_map(|part| match part {
            AssistantPart::ToolCall(call) => Some(call.clone()),
            _ => None,
        });
        calls.collect()
    };
    let wanted = calls(&first);
    if !wanted.iter().any(|call| call.name == "look") {
        return Err("it answers, but it didn't call the tool that it was told to.".into());
    }
    let mut costs = vec![first.usage.and_then(|usage| usage.cost)];
    request.history.push(Arc::new(Message::Assistant(first)));
    request.history.extend(wanted.into_iter().map(|call| {
        Arc::new(Message::ToolResult(ToolResult {
            call_id: call.id,
            parts: vec![Part::Text(SECRET.into())],
            is_error: false,
            execution: None::<ExecutionId>,
        }))
    }));
    let second = whole(models, &request).await?;
    let has_understood = second.parts.iter().any(|part| match part {
        AssistantPart::Text(text) => text.contains(SECRET),
        _ => false,
    });
    if !has_understood {
        return Err("it has called a tool, but didn't say what came back.".into());
    }
    costs.push(second.usage.and_then(|usage| usage.cost));
    Ok(costs.into_iter().flatten().reduce(|all, more| all + more))
}

async fn whole(
    models: &dyn ModelProvider,
    request: &ModelRequest,
) -> Result<AssistantMessage, String> {
    let reply = models.reply(request.clone(), MakeWay::default()).await;
    let mut reply = reply.map_err(|error| error.message)?;
    while let Some(event) = reply.next().await {
        if let ReplyEvent::Finished(reply) = event.map_err(|error| error.message)? {
            return Ok(*reply);
        }
    }
    Err("its answer broke off.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_hidden_in_every_form_in_which_it_is_around() {
        const KEY: &str = "sk-test-Zm9vYmFyYmF6cXV4MTIz";
        let hidden = Hidden::default();
        hide(&hidden, KEY);
        let of_windows: Vec<u8> = KEY.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for text in [
            KEY.to_owned(),
            BASE64_STANDARD.encode(KEY),
            String::from_utf8_lossy(&of_windows).into_owned(),
        ] {
            let shown = format!("before {text} after");
            let shown = hidden.hide(&shown);
            assert!(
                shown.starts_with("before <key hidden by Sepulkit>"),
                "{shown:?}"
            );
            assert!(shown.ends_with(" after") && shown.len() < 50, "{shown:?}");
        }
    }
}
