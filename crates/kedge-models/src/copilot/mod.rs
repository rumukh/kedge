//! GitHub Copilot: its runtime, the sign-in and the model list.

mod catalogue;
mod install;
mod rpc;
mod runtime;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kedge_core::model::{ModelError, ModelErrorKind};
use tokio::{fs, sync::Mutex};

use self::runtime::{AuthStatus, Runtime, SavedAccount, SignInStep, without_tokens};
use crate::{
    access::{Access, Model},
    error::{error, shorten},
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
/// GitHub CLI. [`Copilot::sign_in`] makes one that belongs to Kedge alone. It has its own folder
/// and wins over the others, and [`Copilot::sign_out`] removes it without touching them.
///
/// Variables such as `GH_TOKEN` aren't used, because they're often meant for something else.
///
/// The user's token stays in memory, and never appears in a log or an error.
#[derive(Clone)]
pub struct Copilot {
    shared: Arc<Shared>,
}

struct Shared {
    options: Options,
    offer: RwLock<Option<Arc<Offer>>>,
    /// Held while the runtime is in use, so that there's only one at a time.
    busy: Mutex<()>,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Where Kedge keeps the runtime and a sign-in of its own.
    pub folder: PathBuf,
    /// Uses this `copilot-runtime` instead of downloading one. Kedge can't check where it comes
    /// from.
    pub runtime: Option<PathBuf>,
    /// How long the runtime may take for an answer. Without a network, it tries for about 10
    /// seconds.
    pub patience: Duration,
    /// How old the model list may be before the runtime is asked again.
    pub refresh_after: Duration,
}

impl Options {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            runtime: None,
            patience: Duration::from_secs(60),
            refresh_after: Duration::from_secs(10 * 60),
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
    Kedge,
    /// Shared by the Copilot CLI, the Copilot app and others.
    Copilot,
    GitHubCli,
    Other(String),
}

/// What [`Copilot::sign_in`] needs from the user.
#[async_trait]
pub trait SignIn: Send {
    /// Shows the code. The user has to enter it, on this or any other device.
    async fn show(&mut self, code: DeviceCode);

    /// This computer has no keyring. Asks whether the token may be saved as plain text, in a file
    /// that only this user can read. If not, the sign-in fails.
    async fn allow_plain_text(&mut self) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceCode {
    /// The page where the code has to be entered.
    pub url: String,
    pub code: String,
    pub expires_in: Duration,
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
                busy: Mutex::default(),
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
    /// Dropping the future cancels it.
    pub async fn sign_in(&self, user: &mut dyn SignIn) -> Result<Account, ModelError> {
        let _busy = self.shared.busy.lock().await;
        self.shared.sign_in(user).await
    }

    /// Removes the sign-in that Kedge has made. Those of other programs stay, and Kedge uses them
    /// again. [`Copilot::account`] tells whether there's one.
    ///
    /// GitHub goes on accepting the removed token until the user revokes it in the settings of
    /// their account, or until nobody has used it for a year.
    pub async fn sign_out(&self) -> Result<(), ModelError> {
        let _busy = self.shared.busy.lock().await;
        self.shared.sign_out().await
    }

    fn offer(&self) -> Option<Arc<Offer>> {
        self.shared.offer.read().ok()?.clone()
    }

    /// Asks the runtime, unless somebody else has done so since `known`.
    async fn refresh(&self, known: Option<Arc<Offer>>) -> Result<Arc<Offer>, ModelError> {
        let _busy = self.shared.busy.lock().await;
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
        let refresh_after = self.shared.options.refresh_after;
        let offer = match self.offer() {
            Some(offer) if offer.since.elapsed() < refresh_after => offer,
            known => match (self.refresh(known.clone()).await, known) {
                // An old list is better than none.
                (Err(reason), Some(known)) if reason.kind != ModelErrorKind::SignInNeeded => {
                    tracing::warn!(%reason, "can't get a new model list");
                    known
                }
                (result, _) => result?,
            },
        };
        Ok(offer.models.clone())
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
    fn model(&self, id: &str) -> Result<Arc<Model>, ModelError> {
        let mut models = self.models.iter();
        let model = models.find(|model| model.info.id == id);
        model.cloned().ok_or_else(|| {
            error(
                ModelErrorKind::Rejected,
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

    /// The folder with Kedge's own sign-in. It exists only if there is one.
    fn own_home(&self) -> PathBuf {
        self.options.folder.join("home")
    }

    /// Where a new sign-in is made. It becomes [`Shared::own_home`] when it's complete.
    fn new_home(&self) -> PathBuf {
        self.options.folder.join("home-new")
    }

    async fn start(&self, home: Option<&Path>) -> Result<Runtime, ModelError> {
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

    /// Starts the runtime with the sign-in that Kedge uses.
    async fn start_signed_in(&self) -> Result<(Runtime, AuthStatus), ModelError> {
        let own = self.own_home();
        let own = exists(&own).await.then_some(own);
        let mut runtime = self.start(own.as_deref()).await?;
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
        let is_own = exists(&self.own_home()).await;
        let (runtime, status) = self.start_signed_in().await?;
        runtime.stop().await;
        Ok(Account::new(status, is_own))
    }

    async fn sign_in(&self, user: &mut dyn SignIn) -> Result<Account, ModelError> {
        let (new, own) = (self.new_home(), self.own_home());
        remove(&new).await?;
        create_private(&new).await?;

        let mut runtime = self.start(Some(&new)).await?;
        let result = authenticate(&mut runtime, user).await;
        runtime.stop().await;
        let account = match result {
            Ok(account) => account,
            Err(reason) => {
                remove(&new).await?;
                return Err(reason);
            }
        };
        self.keep(None);
        remove(&own).await?;
        fs::rename(&new, &own).await.map_err(disk)?;
        Ok(Account {
            login: account.login,
            host: account.host,
            source: SignInSource::Kedge,
        })
    }

    async fn sign_out(&self) -> Result<(), ModelError> {
        let own = self.own_home();
        self.keep(None);
        if exists(&own).await {
            self.clear_keyring(&own).await?;
            remove(&own).await?;
        }
        // From a sign-in that was interrupted. It may have a token too.
        remove(&self.new_home()).await
    }

    /// Removes Kedge's token from the computer's keyring, if there is one.
    ///
    /// The runtime names the entries only after the account. So if the user's Copilot programs
    /// have the same account, they share the entry and it has to stay.
    async fn clear_keyring(&self, own: &Path) -> Result<(), ModelError> {
        let mut runtime = self.start(None).await?;
        let shared = runtime.accounts().await;
        runtime.stop().await;
        let shared = shared?;

        let mut runtime = self.start(Some(own)).await?;
        let accounts = runtime.accounts().await;
        for account in accounts.iter().flatten() {
            let is_shared = shared
                .iter()
                .any(|other| other.account_id == account.account_id);
            // Without a keyring this fails, and the token is only in the folder.
            if !is_shared && let Err(reason) = runtime.sign_out(account).await {
                tracing::debug!(%reason, "the runtime can't sign out");
            }
        }
        runtime.stop().await;
        accounts.map(drop)
    }
}

/// Every model that can be called.
async fn list(runtime: &mut Runtime) -> Result<Vec<Arc<Model>>, ModelError> {
    let candidates = catalogue::candidates(runtime.models().await?);
    let ids: Vec<_> = candidates.iter().map(|c| c.info.id.as_str()).collect();
    let endpoints = runtime.endpoints(&ids).await?;
    let mut models = Vec::new();
    let mut problem = None;
    for (candidate, endpoint) in candidates.into_iter().zip(endpoints) {
        let id = candidate.info.id.clone();
        match endpoint.and_then(|endpoint| candidate.with(endpoint)) {
            Ok(model) => models.push(Arc::new(model)),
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

async fn authenticate(
    runtime: &mut Runtime,
    user: &mut dyn SignIn,
) -> Result<SavedAccount, ModelError> {
    let flow = runtime.begin_sign_in().await?;
    let mut allow_plain_text = None;
    loop {
        match runtime.sign_in_step(&flow, allow_plain_text.take()).await? {
            SignInStep::DeviceCode {
                user_code,
                verification_uri,
                expires_in,
            } => {
                user.show(DeviceCode {
                    url: verification_uri,
                    code: user_code,
                    expires_in: Duration::from_secs(expires_in),
                })
                .await;
            }
            SignInStep::PlaintextConsentRequired => {
                allow_plain_text = Some(user.allow_plain_text().await);
            }
            SignInStep::Completed { account } => return Ok(account),
            SignInStep::Failed { reason, message } => {
                // Without a network, only the message says so.
                let is_offline = reason == "github-verification-unavailable"
                    || message.contains("error sending request");
                return Err(if is_offline {
                    error(
                        ModelErrorKind::Connection,
                        "The sign-in failed, because GitHub can't be reached.",
                    )
                } else {
                    let message = shorten(&without_tokens(&message));
                    error(
                        ModelErrorKind::SignInNeeded,
                        format!("The sign-in failed: {message}"),
                    )
                });
            }
            SignInStep::OpenUrl {} => {
                return Err(error(
                    ModelErrorKind::Protocol,
                    "The Copilot runtime wants to open a browser instead of showing a code.",
                ));
            }
        }
    }
}

impl Account {
    fn new(status: AuthStatus, is_own: bool) -> Self {
        Self {
            login: status.login.unwrap_or_default(),
            host: status.host.unwrap_or_default(),
            source: match status.auth_type.as_deref() {
                Some("user") if is_own => SignInSource::Kedge,
                Some("user") => SignInSource::Copilot,
                Some("gh-cli") => SignInSource::GitHubCli,
                other => SignInSource::Other(other.unwrap_or("unknown").to_owned()),
            },
        }
    }
}

async fn exists(path: &Path) -> bool {
    fs::try_exists(path).await.unwrap_or(false)
}

/// Creates a folder that only this user can open. On Windows, that's true for the whole profile.
async fn create_private(folder: &Path) -> Result<(), ModelError> {
    fs::create_dir_all(folder).await.map_err(disk)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let only_owner = std::fs::Permissions::from_mode(0o700);
        fs::set_permissions(folder, only_owner)
            .await
            .map_err(disk)?;
    }
    Ok(())
}

async fn remove(folder: &Path) -> Result<(), ModelError> {
    match fs::remove_dir_all(folder).await {
        Err(reason) if reason.kind() != std::io::ErrorKind::NotFound => Err(disk(reason)),
        _ => Ok(()),
    }
}

fn disk(reason: std::io::Error) -> ModelError {
    error(
        ModelErrorKind::Rejected,
        format!("Can't change Kedge's Copilot sign-in on disk: {reason}"),
    )
}
