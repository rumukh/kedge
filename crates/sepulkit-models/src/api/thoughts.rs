//! Notices when a model couldn't read its earlier thoughts.

use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, Mutex, PoisonError},
};

use sepulkit_core::{
    message::Message,
    model::{ModelError, ModelErrorKind, ModelRequest},
};
use serde::Deserialize;

use crate::error::error;

/// An earlier thought that didn't reach the model, or not in its original context.
#[derive(Deserialize, Hash)]
pub(super) struct Transformation {
    reason: Option<String>,
    /// The ID that it came with. Only GPT says so.
    id: Option<String>,
    /// Where it is in the request. Only Claude says so.
    path: Option<String>,
}

/// What the last request of each conversation has lost, as a hash. Every later one loses the same, and
/// nobody has to read that again.
#[derive(Clone, Default)]
pub(crate) struct Lost(Arc<Mutex<HashMap<String, u64>>>);

/// The earlier thoughts that go out with a request.
pub(crate) struct Thoughts {
    request: Arc<ModelRequest>,
    /// Losing one of them is an error.
    strict: bool,
    lost: Lost,
}

/// An item of an earlier reply.
#[derive(Deserialize)]
struct Item<'a> {
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
}

impl Thoughts {
    pub fn new(request: Arc<ModelRequest>, strict: bool, lost: Lost) -> Self {
        Self {
            request,
            strict,
            lost,
        }
    }

    /// Reports thoughts that were lost because something before them has changed. Other reasons are normal
    /// after a switch to another model.
    pub(super) fn check(&self, changes: &[Transformation]) -> Result<(), ModelError> {
        let is_mismatch = |change: &&Transformation| {
            let reason = change.reason.as_deref().unwrap_or_default();
            reason.contains("prefix")
        };
        let lost: Vec<_> = changes.iter().filter(is_mismatch).collect();
        let Some(first) = lost.first() else {
            return Ok(());
        };
        let count = lost.len();
        if self.strict {
            let place = match &first.path {
                Some(path) => format!(", first of all {path}"),
                None => String::new(),
            };
            let message = format!("The history has changed. Lost thoughts: {count}{place}.");
            return Err(error(ModelErrorKind::Rejected, message));
        }
        if !self.is_news(&lost) {
            return Ok(());
        }
        let (session, model) = (&self.request.cache_key, &self.request.model);
        match self.of_this_stretch(&lost) {
            0 => tracing::info!(
                %session,
                model,
                count,
                "the model can't read thoughts from before the fresh stretch, as expected"
            ),
            unexpected => tracing::warn!(
                %session,
                model,
                count,
                unexpected,
                "the model can't read its earlier thoughts any more, because something before them has changed"
            ),
        }
        Ok(())
    }

    fn is_news(&self, lost: &[&Transformation]) -> bool {
        let mut hash = DefaultHasher::new();
        lost.hash(&mut hash);
        let hash = hash.finish();
        let mut known = self.lost.0.lock().unwrap_or_else(PoisonError::into_inner);
        known.insert(self.request.cache_key.clone(), hash) != Some(hash)
    }

    /// How many of them have come since the stretch has started. Nothing before those may ever change.
    fn of_this_stretch(&self, lost: &[&Transformation]) -> usize {
        let recent = self.request.history.iter().skip(self.request.started_with);
        let bodies = recent.filter_map(|message| match &**message {
            Message::Assistant(reply) => Some(reply.native.as_ref()?.body.get()),
            _ => None,
        });
        let items =
            bodies.flat_map(|body| serde_json::from_str::<Vec<Item>>(body).unwrap_or_default());
        let is_lost = |item: &Item| {
            lost.iter()
                .any(|it| it.id.is_some() && it.id.as_deref() == item.id.as_deref())
        };
        items.filter(is_lost).count()
    }
}
