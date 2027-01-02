use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use async_trait::async_trait;
use sepulkit_core::{
    blob::Blobs,
    message::Part,
    model::{
        MakeWay, ModelError, ModelErrorKind, ModelInfo, ModelProvider, ModelRequest, ReplyStream,
    },
};
use tokio::task::spawn_blocking;

use crate::{
    access::{Access, Model},
    api::{Files, Input, Lost, Prepared, Thoughts, hears, prepare, reader},
    error::error,
    http::{Failure, Http, Limits},
};

/// Sends requests to the models that `A` gives access to.
pub struct Provider<A> {
    access: A,
    blobs: Arc<dyn Blobs>,
    http: Http,
    strict: bool,
    /// Models that turned out to be capable of less than expected.
    lacking: Mutex<HashMap<String, Lacks>>,
    lost: Lost,
}

/// What a model can't do, although its name promised it.
#[derive(Clone, Copy, Default)]
struct Lacks {
    /// See [`Input::plain`].
    news: bool,
    /// See [`Input::cant_drop`].
    dropping: bool,
    /// See [`ModelInfo::accepts_audio`].
    hearing: bool,
}

impl<A: Access> Provider<A> {
    /// `blobs` has the images and recordings of the conversations.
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
            lacking: Mutex::default(),
            lost: Lost::default(),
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
        way: &MakeWay,
    ) -> Result<ReplyStream, Failure> {
        let id = &model.info.id;
        let mut lacks = self.lacks(id);
        let mut doubtful = None;
        let mut parts = request.history.iter().flat_map(|message| message.parts());
        let has_to_hear = request.once && parts.any(Part::is_recording);
        loop {
            if has_to_hear && (lacks.hearing || !hears(model)) {
                let problem = error(ModelErrorKind::Rejected, "This model can't hear.");
                return Err(Failure::Hearing(problem));
            }
            let prepared = self.prepare(model, request, lacks).await?;
            let (has_news, drops_thoughts) = (prepared.has_news, prepared.drops_thoughts);
            let thoughts = Thoughts::new(request.clone(), self.strict, self.lost.clone());
            let reader = reader(model, &request.tools, thoughts);
            let (way, expected) = (way.clone(), request.expected);
            // None of these is a second attempt at the same request, and one that's refused costs nothing.
            match self.http.ask(model, prepared, reader, way, expected).await {
                Err(Failure::Hearing(reason)) if !lacks.hearing => {
                    tracing::warn!(model = id, %reason, "the model can't hear");
                    lacks.hearing = true;
                    self.note(id, |known| known.hearing = true);
                }
                // Maybe this server doesn't know everything we have used. Then no conversation could
                // ever go on.
                Err(Failure::Format(reason)) if has_news || drops_thoughts => {
                    let is_about_thoughts = !has_news || reason.message.contains("binding");
                    match drops_thoughts && is_about_thoughts {
                        true => lacks.dropping = true,
                        false => lacks.news = true,
                    }
                    doubtful.get_or_insert(reason);
                }
                Ok(reply) => {
                    if let Some(reason) = doubtful {
                        tracing::warn!(model = id, %reason, "the model knows less than expected");
                        self.note(id, |known| {
                            known.news |= lacks.news;
                            known.dropping |= lacks.dropping;
                        });
                    }
                    return Ok(reply);
                }
                // So it's about something else, and the first answer says that best.
                Err(Failure::Format(reason)) => {
                    return Err(Failure::Format(doubtful.unwrap_or(reason)));
                }
                refused => return refused,
            }
        }
    }

    fn lacks(&self, model: &str) -> Lacks {
        self.known().get(model).copied().unwrap_or_default()
    }

    fn note(&self, model: &str, change: impl FnOnce(&mut Lacks)) {
        change(self.known().entry(model.to_owned()).or_default());
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, Lacks>> {
        self.lacking.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn prepare(
        &self,
        model: &Arc<Model>,
        request: &Arc<ModelRequest>,
        lacks: Lacks,
    ) -> Result<Prepared, Failure> {
        let prepared = spawn_blocking({
            let (model, request) = (model.clone(), request.clone());
            let (blobs, strict) = (self.blobs.clone(), self.strict);
            move || {
                let hears = hears(&model) && !lacks.hearing;
                let files = Files::load(&request.history, hears, &*blobs).map_err(|reason| {
                    error(
                        ModelErrorKind::Rejected,
                        format!(
                            "Can't read an image or a recording of this conversation: {reason}"
                        ),
                    )
                })?;
                prepare(&Input {
                    model: &model,
                    request: &request,
                    files: &files,
                    strict,
                    plain: lacks.news,
                    cant_drop: lacks.dropping,
                })
            }
        });
        prepared
            .await
            .map_err(|_| error(ModelErrorKind::Rejected, "The request couldn't be built."))
            .flatten()
            .map_err(Failure::Other)
    }
}

#[async_trait]
impl<A: Access> ModelProvider for Provider<A> {
    async fn models(&self) -> Result<Vec<ModelInfo>, ModelError> {
        let models = self.access.models().await?;
        let infos = models.iter().map(|model| {
            let hears = hears(model) && !self.lacks(&model.info.id).hearing;
            ModelInfo {
                accepts_audio: hears,
                ..model.info.clone()
            }
        });
        Ok(infos.collect())
    }

    async fn reply(&self, request: ModelRequest, way: MakeWay) -> Result<ReplyStream, ModelError> {
        let model = self.access.model(&request.model).await?;
        let request = Arc::new(request);
        match self.ask(&model, &request, &way).await {
            Ok(stream) => return Ok(stream),
            Err(Failure::Hearing(reason) | Failure::Format(reason) | Failure::Other(reason)) => {
                return Err(reason);
            }
            Err(Failure::Credential(_)) => {}
        }
        tracing::info!("the credential was refused, asking for a new one");
        let model = self.access.renew(&model).await?;
        self.ask(&model, &request, &way)
            .await
            .map_err(|failure| match failure {
                Failure::Credential(it)
                | Failure::Hearing(it)
                | Failure::Format(it)
                | Failure::Other(it) => it,
            })
    }
}
