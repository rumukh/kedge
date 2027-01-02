//! Where models come from: GitHub Copilot, and whatever the user has beside it.
//!
//! Each source has a list of its own, and the host asks it without waiting for any other. So if one fails,
//! the others don't notice, and what it had before stays. The ID of a model says which one it's from, such as
//! `anthropic/claude-opus-5.6`. Copilot's models have nothing before their name, because for a long time, there
//! was no other source.
//!
//! Sepulkit never goes from one source to another by itself. That's another company with another price, and it
//! gets to read the whole conversation. So that's always up to the user.

use std::{
    iter,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use futures_util::StreamExt;
use sepulkit_core::model::{
    MakeWay, ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream,
};
use sepulkit_link::extension::ModelSource;
use tokio::sync::Notify;

/// What the ID of a model says about where it's from. Copilot's don't say anything.
pub fn origin(model: &str) -> Option<&str> {
    model.split_once('/').map(|(origin, _)| origin)
}

/// See [the module](self).
pub struct Source {
    /// What the IDs of its models start with, before a slash. `None` if it's Copilot.
    pub id: Option<String>,
    /// For people.
    pub name: String,
    pub models: Arc<dyn ModelProvider>,
    /// Fires when its list may not be true any more.
    pub ask: Notify,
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
    problem: Option<String>,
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
        Self {
            id: Some(id.into()),
            name: name.into(),
            models: Arc::new(Beside(models)),
            ask: Notify::new(),
            wanted: Mutex::default(),
        }
    }

    fn copilot(models: Arc<dyn ModelProvider>) -> Self {
        Self {
            id: None,
            name: "GitHub Copilot".into(),
            models,
            ask: Notify::new(),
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
        let problem = wanted.problem.clone().unwrap_or_default();
        (wanted.answered >= turn).then_some(problem)
    }

    /// The host is about to ask. Returns the number for [`Self::has_answered`].
    pub fn is_asked(&self) -> u64 {
        let mut wanted = self.wanted();
        wanted.is_on_its_way = true;
        wanted.asked
    }

    pub fn has_answered(&self, asked: u64, problem: Option<String>) {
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
    others: Vec<Arc<Source>>,
}

impl Sources {
    pub fn new(copilot: Arc<dyn ModelProvider>, others: Vec<Source>) -> Self {
        Self {
            copilot: Arc::new(Source::copilot(copilot)),
            others: others.into_iter().map(Arc::new).collect(),
        }
    }

    pub fn copilot(&self) -> &Arc<Source> {
        &self.copilot
    }

    /// Copilot is the first one.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Source>> {
        iter::once(&self.copilot).chain(&self.others)
    }

    /// The one that a model is from. If that isn't there any more, it's Copilot, which doesn't know this model.
    /// So whoever wants to ask something should take [`Host::provider_of`](crate::host::Host::provider_of).
    pub fn of(&self, model: &str) -> &Arc<Source> {
        let is_from = |it: &&Arc<Source>| it.id.as_deref() == origin(model);
        self.others.iter().find(is_from).unwrap_or(&self.copilot)
    }

    pub fn has_others(&self) -> bool {
        !self.others.is_empty()
    }

    /// Without Copilot, which has none.
    pub fn ids(&self) -> Vec<String> {
        self.others.iter().filter_map(|it| it.id.clone()).collect()
    }

    /// What clients see of those beside Copilot.
    pub fn show(&self) -> Vec<ModelSource> {
        let others = self.others.iter().filter_map(|it| {
            Some(ModelSource {
                id: it.id.clone()?,
                name: it.name.clone(),
                problem: it.wanted().problem.clone(),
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
struct Beside(Arc<dyn ModelProvider>);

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
        self.0.models().await.map_err(not_github)
    }

    async fn reply(&self, request: ModelRequest, way: MakeWay) -> Result<ReplyStream, ModelError> {
        let reply = self.0.reply(request, way).await.map_err(not_github)?;
        Ok(reply.map(|event| event.map_err(not_github)).boxed())
    }
}
