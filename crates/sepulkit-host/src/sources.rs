//! Where models come from: GitHub Copilot, and whatever the user has beside it.
//!
//! Each source has a list of its own, and the host asks it without waiting for any other. So if one fails,
//! the others don't notice, and what it had before stays. The ID of a model says which one it's from, such as
//! `anthropic/claude-opus-5.6`. Copilot's models have nothing before their name, because for a long time, there
//! was no other source.
//!
//! Sepulkit never goes from one source to another by itself. That's another company with another price, and it
//! gets to read the whole conversation. So that's always up to the user.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use ahp_types::state::AutomationEntry;
use async_trait::async_trait;
use futures_util::StreamExt;
use sepulkit_core::model::{
    MakeWay, ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream,
};
use sepulkit_link::{automations::EntryExtra, extension::ModelSource, sources::KeyPage};
use sepulkit_models::refused_key;
use tokio::sync::{self, Notify};
use tokio_util::sync::CancellationToken;

use crate::settings::Memory;

/// What the ID of a model says about where it's from. Copilot's don't say anything.
pub fn origin(model: &str) -> Option<&str> {
    model.split_once('/').map(|(origin, _)| origin)
}

/// The source of the model that the next new session of this automation gets. `None` is Copilot.
pub fn source_of_runs(automation: &AutomationEntry) -> Option<String> {
    match &automation.definition.session.model {
        Some(model) => origin(&model.id).map(str::to_owned),
        None => EntryExtra::of(automation).source,
    }
}

/// See [the module](self).
pub struct Source {
    /// What the IDs of its models start with, before a slash. `None` if it's Copilot.
    pub id: Option<String>,
    /// For people.
    pub name: String,
    /// Where its keys are from, if the user has one.
    pub keys: Option<KeyPage>,
    pub models: Arc<dyn ModelProvider>,
    /// Fires when its list may not be true any more.
    pub ask: Arc<Notify>,
    /// Fires when the user has removed it, or given it another key.
    pub end: CancellationToken,
    wanted: Mutex<Wanted>,
}

/// For those who wait until there's a list.
struct Wanted {
    /// Whether the host is just finding out which models there are, or is about to.
    is_on_its_way: bool,
    /// How often somebody has wanted one.
    asked: u64,
    /// How many of them have an answer. A list or a failure only counts for those who had asked
    /// before the host did, because a moment later everything can be different.
    answered: u64,
    /// Why there are no models, as of the last answer.
    problem: Option<Problem>,
}

#[derive(Clone, Debug)]
pub struct Problem {
    /// For the user.
    pub text: String,
    /// See [`ModelSource::needs_key`].
    pub needs_key: bool,
}

impl From<&str> for Problem {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            needs_key: false,
        }
    }
}

impl Default for Wanted {
    fn default() -> Self {
        Self {
            is_on_its_way: true,
            asked: 0,
            answered: 0,
            problem: None,
        }
    }
}

impl Source {
    /// One beside Copilot. The IDs of all its models have to start with `id` and a slash.
    pub fn new(id: &str, name: &str, models: Arc<dyn ModelProvider>) -> Self {
        let ask = Arc::<Notify>::default();
        Self {
            id: Some(id.into()),
            name: name.into(),
            keys: None,
            models: Arc::new(Beside {
                models,
                refused: None,
                ask: ask.clone(),
            }),
            ask,
            end: CancellationToken::new(),
            wanted: Mutex::default(),
        }
    }

    /// The same for one that knows the user by a key. `keys` is where they get another one.
    pub fn with_key(id: &str, name: &str, keys: &KeyPage, models: Arc<dyn ModelProvider>) -> Self {
        let source = Self::new(id, name, models.clone());
        Self {
            keys: Some(keys.clone()),
            models: Arc::new(Beside {
                models,
                refused: Some(refused_key(name)),
                ask: source.ask.clone(),
            }),
            ..source
        }
    }

    fn copilot(models: Arc<dyn ModelProvider>) -> Self {
        Self {
            id: None,
            name: "GitHub Copilot".into(),
            keys: None,
            models,
            ask: Arc::default(),
            end: CancellationToken::new(),
            wanted: Mutex::default(),
        }
    }

    pub fn is_copilot(&self) -> bool {
        self.id.is_none()
    }

    /// Somebody needs the list. Returns the number for [`Self::answer`].
    pub fn want(&self) -> u64 {
        let turn = {
            let mut wanted = self.wanted();
            wanted.asked += 1;
            wanted.asked
        };
        self.ask.notify_one();
        turn
    }

    /// Whether it has said since then which models there are, and if that hasn't worked, why.
    pub fn answer(&self, turn: u64) -> Option<String> {
        let wanted = self.wanted();
        let problem = wanted.problem.as_ref().map(|it| it.text.clone());
        (wanted.answered >= turn).then(|| problem.unwrap_or_default())
    }

    /// The host is about to ask. Returns the number for [`Self::has_answered`].
    pub fn is_asked(&self) -> u64 {
        let mut wanted = self.wanted();
        wanted.is_on_its_way = true;
        wanted.asked
    }

    pub fn has_answered(&self, asked: u64, problem: Option<Problem>) {
        let mut wanted = self.wanted();
        wanted.is_on_its_way = false;
        (wanted.answered, wanted.problem) = (asked, problem);
    }

    pub fn is_on_its_way(&self) -> bool {
        self.wanted().is_on_its_way
    }

    fn wanted(&self) -> MutexGuard<'_, Wanted> {
        self.wanted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// All of them.
pub struct Sources {
    copilot: Arc<Source>,
    others: RwLock<Vec<Arc<Source>>>,
    /// Whoever adds one or removes one holds this.
    pub changing: sync::Mutex<()>,
}

impl Sources {
    pub fn new(copilot: Arc<dyn ModelProvider>, others: Vec<Source>) -> Self {
        Self {
            copilot: Arc::new(Source::copilot(copilot)),
            others: RwLock::new(others.into_iter().map(Arc::new).collect()),
            changing: sync::Mutex::default(),
        }
    }

    fn others(&self) -> Vec<Arc<Source>> {
        let others = self.others.read().unwrap_or_else(PoisonError::into_inner);
        others.clone()
    }

    pub fn copilot(&self) -> &Arc<Source> {
        &self.copilot
    }

    /// Copilot is the first one.
    pub fn all(&self) -> Vec<Arc<Source>> {
        let mut all = self.others();
        all.insert(0, self.copilot.clone());
        all
    }

    /// The one that a model is from. If that isn't there any more, it's Copilot, which doesn't know this model.
    /// So whoever wants to ask something should take [`Host::provider_of`](crate::host::Host::provider_of).
    pub fn of(&self, model: &str) -> Arc<Source> {
        let is_from = |it: &Arc<Source>| it.id.as_deref() == origin(model);
        let found = self.others().into_iter().find(is_from);
        found.unwrap_or_else(|| self.copilot.clone())
    }

    pub fn has_others(&self) -> bool {
        !self.others().is_empty()
    }

    /// Without Copilot, which has none.
    pub fn ids(&self) -> Vec<String> {
        self.others()
            .iter()
            .filter_map(|it| it.id.clone())
            .collect()
    }

    /// Takes the place of the one with the same ID, if there is one.
    pub fn put(&self, source: Source) -> Arc<Source> {
        let source = Arc::new(source);
        let mut others = self.others.write().unwrap_or_else(PoisonError::into_inner);
        match others.iter_mut().find(|it| it.id == source.id) {
            Some(old) => std::mem::replace(old, source.clone()).end.cancel(),
            None => others.push(source.clone()),
        }
        source
    }

    pub fn take(&self, id: &str) {
        let mut others = self.others.write().unwrap_or_else(PoisonError::into_inner);
        others.retain(|source| {
            let stays = source.id.as_deref() != Some(id);
            if !stays {
                source.end.cancel();
            }
            stays
        });
    }

    /// What clients see of those beside Copilot. `memory` has their models.
    pub fn show(&self, memory: &Memory) -> Vec<ModelSource> {
        let others = self.others();
        let others = others.iter().filter_map(|it| {
            let models = memory.models_of(it.id.as_deref()).len();
            let problem = it.wanted().problem.clone();
            Some(ModelSource {
                id: it.id.clone()?,
                name: it.name.clone(),
                needs_key: problem.as_ref().is_some_and(|it| it.needs_key),
                problem: problem.map(|it| it.text),
                models: u32::try_from(models).unwrap_or(u32::MAX),
                keys: it.keys.clone(),
            })
        });
        others.collect()
    }
}
/// Stands for a source that nobody should ask, and only says why.
pub struct Nobody(ModelError);

impl Nobody {
    /// Copilot, for somebody who doesn't want it. Otherwise, GitHub's own program would be downloaded, only to
    /// say the same.
    pub fn without_sign_in() -> Self {
        let message = "This model is from GitHub Copilot, and you aren't signed in there.";
        Self::new(ModelErrorKind::SignInNeeded, message)
    }

    /// One that the user has added, if its key isn't of any use.
    pub fn without_key(name: &str, problem: &str) -> Self {
        let message = format!("{name} needs its key again: {problem}.");
        Self::new(ModelErrorKind::NotAllowed, message)
    }

    /// One that isn't there any more.
    pub fn instead_of(model: &str) -> Self {
        let message = format!("There's no model called \"{model}\".");
        Self::new(ModelErrorKind::NoModel, message)
    }

    fn new(kind: ModelErrorKind, message: impl Into<String>) -> Self {
        Self(ModelError {
            kind,
            message: message.into(),
            retry_after: None,
        })
    }
}

#[async_trait]
impl ModelProvider for Nobody {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        Err(self.0.clone())
    }

    async fn reply(&self, _: ModelRequest, _: MakeWay) -> Result<ReplyStream, ModelError> {
        Err(self.0.clone())
    }
}

/// For Sepulkit, signing in means GitHub. So if somebody else doesn't accept the user's key, that's another
/// kind of error, and nobody has to sign in because of that.
struct Beside {
    models: Arc<dyn ModelProvider>,
    /// What to say if that's how it is with the list. `None` if the user has no key there.
    refused: Option<String>,
    /// See [`Source::ask`].
    ask: Arc<Notify>,
}

fn not_github(error: ModelError) -> ModelError {
    match error.kind {
        ModelErrorKind::SignInNeeded => ModelError {
            kind: ModelErrorKind::NotAllowed,
            ..error
        },
        _ => error,
    }
}

#[async_trait]
impl ModelProvider for Beside {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        let models = self.models.models().await;
        models.map_err(|error| match &self.refused {
            Some(refused) if error.kind == ModelErrorKind::SignInNeeded => ModelError {
                message: refused.clone(),
                ..not_github(error)
            },
            _ => not_github(error),
        })
    }

    async fn reply(&self, request: ModelRequest, way: MakeWay) -> Result<ReplyStream, ModelError> {
        let reply = self.models.reply(request, way).await;
        let reply = reply.map_err(|error| {
            if error.kind == ModelErrorKind::SignInNeeded {
                // Others should hear of it before they ask for something as well.
                self.ask.notify_one();
            }
            not_github(error)
        })?;
        Ok(reply.map(|event| event.map_err(not_github)).boxed())
    }
}
