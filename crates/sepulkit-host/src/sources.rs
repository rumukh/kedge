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

/// What the ID of a model says about where it's from. If there's no such source, that doesn't mean anything, and
/// it's one of Copilot.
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
#[derive(Default)]
struct Wanted {
    /// How often somebody has wanted one.
    asked: u64,
    /// How many of them have an answer. A list or a failure only counts for those who had asked
    /// before the host did, because a moment later everything can be different.
    answered: u64,
    /// Why there are no models, as of the last answer.
    problem: Option<String>,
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

    /// For [`Self::has_answered`], before the host asks.
    pub fn asked(&self) -> u64 {
        self.wanted().asked
    }

    pub fn has_answered(&self, asked: u64, problem: Option<String>) {
        let mut wanted = self.wanted();
        (wanted.answered, wanted.problem) = (asked, problem);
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

    /// The one that a model is from.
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
