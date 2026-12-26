use std::sync::Arc;

use async_trait::async_trait;
use kedge_core::{
    blob::Blobs,
    model::{ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream},
};
use tokio::task::spawn_blocking;

use crate::{
    access::{Access, Model},
    api::{Images, Input, body, reader},
    error::error,
    http::{Failure, Http, Limits},
};

/// Sends requests to the models that `A` gives access to.
pub struct Provider<A> {
    access: A,
    blobs: Arc<dyn Blobs>,
    http: Http,
    strict: bool,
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
        let body = spawn_blocking({
            let (model, request) = (model.clone(), request.clone());
            let (blobs, strict) = (self.blobs.clone(), self.strict);
            move || {
                let images = Images::load(&request.history, &*blobs).map_err(|reason| {
                    error(
                        ModelErrorKind::Rejected,
                        format!("Can't read an image of this conversation: {reason}"),
                    )
                })?;
                body(&Input {
                    model: &model,
                    request: &request,
                    images: &images,
                    strict,
                })
            }
        });
        let body = body
            .await
            .map_err(|_| error(ModelErrorKind::Rejected, "The request couldn't be built."))
            .flatten()
            .map_err(Failure::Other)?;
        let endpoint = &model.endpoint;
        let reader = reader(endpoint.api, request.model.clone(), self.strict);
        self.http
            .ask(endpoint, self.strict, body.into(), reader)
            .await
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
            Err(Failure::Other(reason)) => return Err(reason),
            Err(Failure::Credential(_)) => {}
        }
        tracing::info!("the credential was refused, asking for a new one");
        let model = self.access.renew(&model).await?;
        self.ask(&model, &request).await.map_err(|failure| {
            let (Failure::Credential(reason) | Failure::Other(reason)) = failure;
            reason
        })
    }
}
