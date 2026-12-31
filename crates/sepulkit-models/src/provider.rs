use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use sepulkit_core::{
    blob::Blobs,
    model::{ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream},
};
use tokio::task::spawn_blocking;

use crate::{
    access::{Access, Model},
    api::{Images, Input, Prepared, prepare, reader},
    error::error,
    http::{Failure, Http, Limits},
};

/// Sends requests to the models that `A` gives access to.
pub struct Provider<A> {
    access: A,
    blobs: Arc<dyn Blobs>,
    http: Http,
    strict: bool,
    /// Models that turned out to know less than expected, see [`Input::plain`].
    plain: Mutex<HashSet<String>>,
}

impl<A: Access> Provider<A> {
    /// `blobs` has the images of the conversations.
    pub fn new(access: A, blobs: Arc<dyn Blobs>) -> Result<Self, ModelError> {
        Self::with_limits(access, blobs, Limits::default())
    }

    pub fn with_limits(
        access: A,
        blobs: Arc<dyn Blobs>,
        limits: Limits,
    ) -> Result<Self, ModelError> {
        Ok(Self {
            access,
            blobs,
            http: Http::new(limits)?,
            strict: false,
            plain: Mutex::default(),
        })
    }

    /// Fails a request if something before an earlier thought has changed, so that the model
    /// would lose it. Without this, Claude's earlier thinking gets lost without a word, and GPT's
    /// with a line in the log.
    ///
    /// Meant for tests, because it needs a beta feature of Claude's API, and because the loop
    /// changes the history on purpose when it starts a fresh stretch.
    pub fn strict(mut self) -> Self {
        self.strict = true;
        self
    }

    async fn ask(
        &self,
        model: &Arc<Model>,
        request: &Arc<ModelRequest>,
    ) -> Result<ReplyStream, Failure> {
        let id = &model.info.id;
        let plain = self.plain().contains(id);
        let prepared = self.prepare(model, request, plain).await?;
        let is_plain = prepared.plain;
        let refused = match self.send(model, request, prepared).await {
            Err(Failure::Format(reason)) if !is_plain => reason,
            result => return result,
        };
        // Maybe this server doesn't know everything we have used. Then no conversation could ever
        // go on. This isn't a second attempt at the same request, and one that's refused costs
        // nothing.
        let prepared = self.prepare(model, request, true).await?;
        let reply = self.send(model, request, prepared).await?;
        tracing::warn!(model = id, reason = %refused, "the model knows less than expected");
        self.plain().insert(id.clone());
        Ok(reply)
    }
    fn plain(&self) -> MutexGuard<'_, HashSet<String>> {
        self.plain.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn prepare(
        &self,
        model: &Arc<Model>,
        request: &Arc<ModelRequest>,
        plain: bool,
    ) -> Result<Prepared, Failure> {
        let prepared = spawn_blocking({
            let (model, request) = (model.clone(), request.clone());
            let (blobs, strict) = (self.blobs.clone(), self.strict);
            move || {
                let images = Images::load(&request.history, &*blobs).map_err(|reason| {
                    error(
                        ModelErrorKind::Rejected,
                        format!("Can't read an image of this conversation: {reason}"),
                    )
                })?;
                prepare(&Input {
                    model: &model,
                    request: &request,
                    images: &images,
                    strict,
                    plain,
                })
            }
        });
        prepared
            .await
            .map_err(|_| error(ModelErrorKind::Rejected, "The request couldn't be built."))
            .flatten()
            .map_err(Failure::Other)
    }

    async fn send(
        &self,
        model: &Model,
        request: &ModelRequest,
        prepared: Prepared,
    ) -> Result<ReplyStream, Failure> {
        let endpoint = &model.endpoint;
        let reader = reader(endpoint.api, request.model.clone(), self.strict);
        self.http.ask(endpoint, prepared, reader).await
    }
}

#[async_trait]
impl<A: Access> ModelProvider for Provider<A> {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        let models = self.access.models().await?;
        Ok(models.iter().map(|model| model.info.clone()).collect())
    }

    async fn reply(&self, request: ModelRequest) -> Result<ReplyStream, ModelError> {
        let model = self.access.model(&request.model).await?;
        let request = Arc::new(request);
        match self.ask(&model, &request).await {
            Ok(stream) => return Ok(stream),
            Err(Failure::Format(reason) | Failure::Other(reason)) => return Err(reason),
            Err(Failure::Credential(_)) => {}
        }
        tracing::info!("the credential was refused, asking for a new one");
        let model = self.access.renew(&model).await?;
        self.ask(&model, &request).await.map_err(|failure| {
            let (Failure::Credential(reason) | Failure::Format(reason) | Failure::Other(reason)) =
                failure;
            reason
        })
    }
}
