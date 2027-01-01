//! GitHub Copilot: its runtime, the sign-in and the model list.

mod catalogue;
mod folders;
mod install;
mod rpc;
mod runtime;
mod search;
mod sign_in;

use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use sepulkit_core::model::{ModelError, ModelErrorKind};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::timeout,
};

use self::{
    runtime::{AuthStatus, Home, Runtime},
    sign_in::exists,
};
pub use self::{
    search::{Found, FoundPage, Search},
    sign_in::{DeviceCode, SignIn},
};
use crate::{
    access::{Access, Model},
    error::error,
};
/// Access to the models of GitHub Copilot, with the user's own sign-in. Cheap to clone.
///
/// It asks the official Copilot runtime, which it downloads on first use and starts only for a
/// moment whenever it needs an answer. One answer covers all models and is kept until the server
/// refuses it.
///
/// # Whose sign-in is used
///
/// Usually the one that's there: of the Copilot CLI and other Copilot programs, or else of the
/// GitHub CLI. [`Copilot::sign_in`] makes one that belongs to Sepulkit alone. It has its own folder
/// and wins over the others, and [`Copilot::sign_out`] removes it without touching them.
///
/// Of the variables that Copilot programs know, only `COPILOT_HOME` counts. Tokens such as
/// `GH_TOKEN` are often meant for something else.
///
/// The user's token stays in memory, and never appears in a log or an error.
#[derive(Clone)]
pub struct Copilot {
    shared: Arc<Shared>,
}

struct Shared {
    options: Options,
    offer: RwLock<Option<Arc<Offer>>>,
    /// Held while the runtime is in use with the current sign-in, so that there's only one at a
    /// time.
    busy: Arc<Mutex<()>>,
    /// Held while somebody signs in or out.
    signing: Mutex<()>,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Where Sepulkit keeps the runtime and a sign-in of its own.
    pub folder: PathBuf,
    /// Uses this `copilot-runtime` instead of downloading one. Sepulkit can't check where it comes
    /// from.
    pub runtime: Option<PathBuf>,
    /// How long the runtime may take for an answer. Without a network, it tries for about 10
    /// seconds.
    pub patience: Duration,
    /// How old the model list may be before the runtime is asked again.
    pub refresh_after: Duration,
    /// How long to wait for a new model list if there's an old one. It usually takes 1 to 2
    /// seconds, and goes on in the background if it takes longer.
    pub longest_wait: Duration,
}

impl Options {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            runtime: None,
            patience: Duration::from_secs(60),
            refresh_after: Duration::from_secs(10 * 60),
            longest_wait: Duration::from_secs(3),
        }
    }
}

/// What the runtime has said about the models.
struct Offer {
    since: Instant,
    models: Vec<Arc<Model>>,
}

/// Who's signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub login: String,
    /// Such as `https://github.com`.
    pub host: String,
    pub source: SignInSource,
}

/// The program that a sign-in belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInSource {
    /// Made with [`Copilot::sign_in`].
    Sepulkit,
    /// Shared by the Copilot CLI, the Copilot app and others.
    Copilot,
    GitHubCli,
    Other(String),
}

impl Copilot {
    /// Keeps the runtime, and a sign-in of its own if there is one, in `folder`.
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self::with_options(Options::new(folder))
    }

    pub fn with_options(options: Options) -> Self {
        Self {
            shared: Arc::new(Shared {
                options,
                offer: RwLock::default(),
                busy: Arc::default(),
                signing: Mutex::default(),
            }),
        }
    }

    /// Who's signed in. Fails with [`ModelErrorKind::SignInNeeded`] if nobody is.
    pub async fn account(&self) -> Result<Account, ModelError> {
        let _busy = self.shared.busy.lock().await;
        self.shared.account().await
    }

    /// Signs in with a code. Works on a computer without a browser or a desktop.
    ///
    /// Until the user has entered the code, everything else goes on with the previous sign-in.
    /// Dropping the future cancels it.
    pub async fn sign_in(&self, user: &mut dyn SignIn) -> Result<Account, ModelError> {
        self.shared.sign_in(user).await
    }

    /// Removes the sign-in that Sepulkit has made. Those of other programs stay, and Sepulkit uses them
    /// again. [`Copilot::account`] tells whether there's one.
    ///
    /// The computer's keyring has only one token for each account. If one of the user's other
    /// Copilot programs or the GitHub CLI has the same account, it stays there. Sepulkit only finds
    /// programs that use the usual Copilot folder, or the one in `COPILOT_HOME`. All others with
    /// the same account have to sign in again.
    ///
    /// Fails if a token can't be removed from the keyring.
    ///
    /// GitHub goes on accepting the removed token until the user revokes it in the settings of
    /// their account, or until nobody has used it for a year.
    ///
    /// Returns false at once if there's nothing to remove. Everything else needs the runtime, and
    /// the first time, that would be a large download.
    pub async fn sign_out(&self) -> Result<bool, ModelError> {
        self.shared.sign_out().await
    }

    fn offer(&self) -> Option<Arc<Offer>> {
        self.shared.offer.read().ok()?.clone()
    }

    /// Asks the runtime, unless somebody else has done so since `known`.
    async fn refresh(&self, known: Option<Arc<Offer>>) -> Result<Arc<Offer>, ModelError> {
        let busy = self.shared.busy.clone().lock_owned().await;
        self.refresh_now(known, busy).await
    }

    async fn refresh_now(
        &self,
        known: Option<Arc<Offer>>,
        _busy: OwnedMutexGuard<()>,
    ) -> Result<Arc<Offer>, ModelError> {
        if let Some(offer) = self.offer()
            && known.is_none_or(|known| !Arc::ptr_eq(&known, &offer))
        {
            return Ok(offer);
        }
        let result = self.shared.ask().await.map(Arc::new);
        match &result {
            Ok(offer) => self.shared.keep(Some(offer.clone())),
            // Nobody is signed in any more, so what's known is worthless.
            Err(reason) if reason.kind == ModelErrorKind::SignInNeeded => self.shared.keep(None),
            Err(_) => {}
        }
        result
    }
}

#[async_trait]
impl Access for Copilot {
    async fn models(&self) -> Result<Vec<Arc<Model>>, ModelError> {
        let Some(known) = self.offer() else {
            return Ok(self.refresh(None).await?.models.clone());
        };
        if known.since.elapsed() < self.shared.options.refresh_after {
            return Ok(known.models.clone());
        }
        // An old list is better than a long wait. Whoever has begun to refresh it goes on in the
        // background, but nobody else queues up for that.
        let refresh = async {
            let busy = self.shared.busy.clone().lock_owned().await;
            let (copilot, known) = (self.clone(), known.clone());
            tokio::spawn(async move { copilot.refresh_now(Some(known), busy).await }).await
        };
        match timeout(self.shared.options.longest_wait, refresh).await {
            Ok(Ok(Ok(new))) => Ok(new.models.clone()),
            Ok(Ok(Err(reason))) if reason.kind == ModelErrorKind::SignInNeeded => Err(reason),
            Ok(Ok(Err(reason))) => {
                tracing::warn!(%reason, "can't get a new model list");
                Ok(known.models.clone())
            }
            _ => Ok(known.models.clone()),
        }
    }
    async fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        let known = self.offer();
        if let Some(offer) = &known
            && let Ok(model) = offer.model(id)
        {
            return Ok(model);
        }
        self.refresh(known).await?.model(id)
    }

    async fn renew(&self, refused: &Arc<Model>) -> Result<Arc<Model>, ModelError> {
        let id = &refused.info.id;
        let known = self.offer();
        if let Some(offer) = &known
            && let Ok(model) = offer.model(id)
            && !Arc::ptr_eq(&model, refused)
        {
            // Another request had the same problem and was faster.
            return Ok(model);
        }
        self.refresh(known).await?.model(id)
    }
}

impl Offer {
    fn any(&self) -> Result<&Model, ModelError> {
        let any = self.models.first();
        any.map(|model| &**model).ok_or_else(|| {
            let message = "Copilot doesn't offer any model to you.";
            error(ModelErrorKind::NotAllowed, message)
        })
    }

    fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        let mut models = self.models.iter();
        let model = models.find(|model| model.info.id == id);
        model.cloned().ok_or_else(|| {
            error(
                ModelErrorKind::NotAllowed,
                format!("Copilot doesn't offer the model {id} to you."),
            )
        })
    }
}

impl Shared {
    fn keep(&self, offer: Option<Arc<Offer>>) {
        if let Ok(mut kept) = self.offer.write() {
            *kept = offer;
        }
    }

    async fn start(&self, home: Home<'_>) -> Result<Runtime, ModelError> {
        let patience = self.options.patience;
        if let Some(program) = &self.options.runtime {
            return Runtime::start(program, home, patience).await;
        }
        let folder = self.options.folder.join("runtime");
        let program = install::install(&folder).await?;
        match Runtime::start(&program, home, patience).await {
            Err(reason) if install::remove_if_damaged(&folder).await => {
                tracing::warn!(%reason, "the Copilot runtime was damaged, getting it again");
                let program = install::install(&folder).await?;
                Runtime::start(&program, home, patience).await
            }
            result => result,
        }
    }

    /// Starts the runtime with the sign-in that Sepulkit uses.
    async fn start_signed_in(&self) -> Result<(Runtime, AuthStatus), ModelError> {
        self.recover_home().await?;
        let own = self.own_home();
        let home = if exists(&own).await {
            Home::Own(&own)
        } else {
            Home::User
        };
        let mut runtime = self.start(home).await?;
        match runtime.status().await {
            Ok(status) => Ok((runtime, status)),
            Err(reason) => {
                runtime.stop().await;
                Err(reason)
            }
        }
    }

    async fn ask(&self) -> Result<Offer, ModelError> {
        let since = Instant::now();
        let (mut runtime, _) = self.start_signed_in().await?;
        let models = list(&mut runtime).await;
        runtime.stop().await;
        let models = models?;
        tracing::debug!(
            models = models.len(),
            milliseconds = since.elapsed().as_millis(),
            "asked the Copilot runtime"
        );
        Ok(Offer { since, models })
    }

    async fn account(&self) -> Result<Account, ModelError> {
        let (runtime, status) = self.start_signed_in().await?;
        runtime.stop().await;
        let is_own = exists(&self.own_home()).await;
        Ok(Account::new(status, is_own))
    }
}

/// Every model that can be called.
async fn list(runtime: &mut Runtime) -> Result<Vec<Arc<Model>>, ModelError> {
    let candidates = catalogue::candidates(runtime.models().await?)?;
    let ids: Vec<_> = candidates.iter().map(|c| c.info.id.as_str()).collect();
    let endpoints = runtime.endpoints(&ids).await?;
    let mut models = Vec::new();
    let mut problem = None;
    for (candidate, endpoint) in candidates.into_iter().zip(endpoints) {
        let id = candidate.info.id.clone();
        match endpoint.and_then(|endpoint| candidate.with(endpoint)) {
            Ok(model) => models.push(Arc::new(model)),
            // The others may only be missing for the same reason.
            Err(reason) if reason.kind == ModelErrorKind::Connection => return Err(reason),
            Err(reason) => {
                tracing::warn!(model = id, %reason, "left out a model");
                problem = Some(reason);
            }
        }
    }
    match problem {
        // One broken model is left out. If all of them are, it's something else.
        Some(reason) if models.is_empty() => Err(reason),
        _ => Ok(models),
    }
}

impl Account {
    fn new(status: AuthStatus, is_own: bool) -> Self {
        Self {
            login: status.login.unwrap_or_default(),
            host: status.host.unwrap_or_default(),
            source: match status.auth_type.as_deref() {
                Some("user") if is_own => SignInSource::Sepulkit,
                Some("user") => SignInSource::Copilot,
                Some("gh-cli") => SignInSource::GitHubCli,
                other => SignInSource::Other(other.unwrap_or("unknown").to_owned()),
            },
        }
    }
}
