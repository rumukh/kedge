//! Everything that the parts of the host share.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kedge_core::{
    agent::{Limits, ModelChoice, Setup},
    model::{ModelErrorKind, ModelProvider},
    tool::{Tool, ToolSpec},
};
use kedge_link::{
    extension::{Identity, SignIn},
    files,
    place::Place,
};
use kedge_store::Store;
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
    task::AbortHandle,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    Parts, WarmUp,
    hub::Hub,
    models,
    rpc::Fault,
    session::Job,
    sessions::Sessions,
    settings::{Memory, Remembered},
    shared::{About, Root},
    sign_in::{Account, SignedIn, User},
    system,
};

/// How often the host asks which models there are.
const MODELS_EVERY: Duration = Duration::from_secs(3600);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(300);

/// The first time, much more may have to be downloaded than the list.
const LONGEST_FIRST_LIST: Duration = Duration::from_secs(180);

pub struct Host {
    pub identity: Identity,
    pub hub: Arc<Hub>,
    pub store: Store,
    pub remembered: Remembered,
    pub root: Root,
    pub about: About,
    pub models: Arc<dyn ModelProvider>,
    pub tools: Tools,
    /// Makes the next call start faster.
    pub warm_up: WarmUp,
    pub sessions: Sessions,
    /// The clients that are connected.
    pub connections: TaskTracker,
    /// Where models, tools and other slow things run. A tool that blocks its thread mustn't keep
    /// the host from answering.
    pub work: Handle,
    /// Fires when the host is about to end.
    pub stop: CancellationToken,
    account: Arc<dyn Account>,
    first_use: &'static str,
    signing_in: Mutex<Option<SigningIn>>,
    ask_for_models: Notify,
    /// Why there are no models, as of the last answer. `None` until there was one.
    models_answer: Mutex<Option<String>>,
}

impl Host {
    pub fn new(
        place: &Place,
        store: Store,
        parts: Parts,
        work: Handle,
        stop: CancellationToken,
    ) -> Result<Self, kedge_store::StoreError> {
        let sessions = store.list()?.len();
        let remembered = Remembered::open(&place.folder);
        let memory = remembered.get();
        let identity = Identity {
            instance: uuid::Uuid::new_v4(),
            version: env!("CARGO_PKG_VERSION").into(),
            process: std::process::id(),
        };
        // Higher than every number of an earlier host, as long as none has sent more than a
        // thousand actions in every millisecond of its life.
        let first = crate::session::now().0 * 1000;
        Ok(Self {
            root: Root::new(&memory.models, sessions),
            about: About::new(
                identity.clone(),
                show_folders(&memory.trusted_folders),
                next_model(&memory).as_ref().map(models::selection),
            ),
            identity,
            hub: Arc::new(Hub::new(first)),
            store,
            remembered,
            models: parts.models,
            tools: Tools::new(parts.tools),
            warm_up: parts.warm_up,
            sessions: Sessions::default(),
            connections: TaskTracker::new(),
            work,
            stop,
            account: parts.account,
            first_use: parts.first_use,
            signing_in: Mutex::default(),
            ask_for_models: Notify::new(),
            models_answer: Mutex::default(),
        })
    }

    /// What an agent works with. Without a folder, only enough to open it.
    pub fn setup(&self, folder: Option<&Path>) -> Setup {
        Setup {
            system: folder.map_or_else(|| "".into(), system::prompt),
            tools: self.tools.specs.clone(),
            limits: Limits::default(),
        }
    }

    // Models.

    /// The model for a new session. Right after the first start, this blocks until it's known
    /// which ones there are.
    pub fn default_model(&self) -> Result<ModelChoice, Fault> {
        let start = Instant::now();
        loop {
            // In this order, because the list is saved before anyone learns that it's there.
            let answer = self.models_answer.lock();
            let answer = answer.unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(model) = next_model(&self.remembered.get()) {
                return Ok(model);
            }
            let problem = match answer {
                Some(problem) => problem,
                None if start.elapsed() > LONGEST_FIRST_LIST => {
                    "Kedge is still getting them, so try again in a moment.".into()
                }
                None if self.stop.is_cancelled() => "The host is about to end.".into(),
                None => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };
            let message = format!("Kedge doesn't know any models yet. {problem}");
            return Err(Fault::internal(message));
        }
    }

    /// The model for the next new session. Blocks if it's another one.
    pub fn prefer(&self, model: ModelChoice) {
        let changed = self.remembered.change(|memory| memory.model = Some(model));
        match changed {
            Ok(memory) => self.show_next_model(&memory),
            Err(error) => tracing::warn!(%error, "couldn't remember the chosen model"),
        }
    }

    fn show_next_model(&self, memory: &Memory) {
        let model = next_model(memory);
        self.about
            .set_model(&self.hub, model.as_ref().map(models::selection));
    }

    /// Keeps the list of models up to date. Runs as long as the host.
    pub async fn follow_models(self: Arc<Self>) {
        let mut retry = FIRST_RETRY;
        loop {
            if self.remembered.get().models.is_empty() {
                let first_use = Some(self.first_use.to_owned());
                self.about.set_preparing(&self.hub, first_use);
            }
            let answer = self.models.models().await;
            self.about.set_preparing(&self.hub, None);
            let problem = match &answer {
                Ok(_) => String::new(),
                Err(error) if error.kind == ModelErrorKind::SignInNeeded => {
                    "Sign in to get them.".into()
                }
                Err(error) => error.message.clone(),
            };
            let pause = match answer {
                Ok(models) => {
                    retry = FIRST_RETRY;
                    let host = self.clone();
                    let saved = tokio::task::spawn_blocking(move || {
                        let saved = host.remembered.change(|memory| {
                            memory.models.clone_from(&models);
                        });
                        host.root.set_models(&host.hub, &models);
                        host.show_next_model(&saved?);
                        Ok::<(), std::io::Error>(())
                    });
                    if let Ok(Err(error)) = saved.await {
                        tracing::warn!(%error, "couldn't remember the models");
                    }
                    MODELS_EVERY
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't get the list of models");
                    if error.kind == ModelErrorKind::SignInNeeded {
                        self.sign_in_has_ended(&error.message);
                        MODELS_EVERY
                    } else {
                        let pause = retry;
                        retry = (retry * 2).min(LONGEST_RETRY);
                        pause
                    }
                }
            };
            *self
                .models_answer
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(problem);
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.ask_for_models.notified() => {}
            }
        }
    }

    // Folders.

    /// Blocks.
    pub fn trust(self: &Arc<Self>, folder: &str, trusted: bool) -> Result<(), Fault> {
        let folder = Path::new(folder);
        if !folder.is_absolute() {
            return Err(Fault::invalid("The path of the folder has to be complete."));
        }
        let real = files::real_path(folder);
        // It may be gone when the user takes the trust back.
        let real = match real {
            Ok(real) => real,
            Err(_) if !trusted => folder.to_owned(),
            Err(error) => {
                let message = format!("Can't find the folder {}: {error}.", folder.display());
                return Err(Fault::invalid(message));
            }
        };
        let changed = self.remembered.change(|memory| {
            memory.trusted_folders.retain(|folder| *folder != real);
            if trusted {
                memory.trusted_folders.push(real);
            }
        });
        let memory = changed
            .map_err(|error| Fault::internal(format!("The change couldn't be saved: {error}.")))?;
        let folders = show_folders(&memory.trusted_folders);
        self.about.set_trusted(&self.hub, folders);
        self.sessions.tell_all(|| Job::TrustChanged);
        Ok(())
    }

    // Signing in.

    pub async fn find_account(self: Arc<Self>) {
        let sign_in = self.ask_who_is_signed_in().await;
        // The user may have been faster.
        if self.about.get().sign_in == SignIn::Unknown {
            self.about.set_sign_in(&self.hub, sign_in);
        }
    }

    async fn ask_who_is_signed_in(&self) -> SignIn {
        match self.account.find().await {
            Ok(Some(who)) => signed_in(who),
            Ok(None) => SignIn::SignedOut { problem: None },
            Err(problem) => SignIn::SignedOut {
                problem: Some(problem),
            },
        }
    }

    /// `plain_text` says whether the token may be saved without a keyring.
    pub fn sign_in(self: &Arc<Self>, plain_text: Option<bool>) {
        let signing_in = self.signing_in.lock();
        let mut signing_in = signing_in.unwrap_or_else(PoisonError::into_inner);
        let running = signing_in.as_ref().filter(|it| !it.task.is_finished());
        if let Some(running) = running {
            if let Some(answer) = plain_text {
                let _ = running.plain_text.send(Some(answer));
            }
            return;
        }
        let before = self.about.get().sign_in;
        // Someone who shares the sign-in of another program may want one of their own.
        if matches!(before, SignIn::SignedIn { through: None, .. }) {
            return;
        }
        // Whatever went wrong last time is over. If it goes wrong again, everyone sees it.
        let sign_in = SignIn::SignedOut { problem: None };
        self.about.set_sign_in(&self.hub, sign_in);
        let (plain_text, answer) = watch::channel(plain_text);
        let host = self.clone();
        let task = self.work.spawn(async move {
            let mut client = Clients {
                host: host.clone(),
                plain_text: answer,
            };
            let sign_in = match host.account.sign_in(&mut client).await {
                Ok(who) => signed_in(who),
                Err(problem) => SignIn::SignedOut {
                    problem: Some(problem),
                },
            };
            host.about.set_sign_in(&host.hub, sign_in);
            host.ask_for_models.notify_one();
        });
        *signing_in = Some(SigningIn {
            task: task.abort_handle(),
            plain_text,
        });
    }

    pub async fn sign_out(&self) -> Result<(), Fault> {
        self.stop_signing_in();
        self.account.sign_out().await.map_err(Fault::internal)?;
        let sign_in = self.ask_who_is_signed_in().await;
        self.about.set_sign_in(&self.hub, sign_in);
        self.ask_for_models.notify_one();
        Ok(())
    }
    fn stop_signing_in(&self) {
        let mut signing_in = self
            .signing_in
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(signing_in) = signing_in.take() {
            signing_in.task.abort();
        }
    }

    /// The server doesn't accept our credentials any more.
    pub fn sign_in_has_ended(&self, problem: &str) {
        let sign_in = self.about.get().sign_in;
        let is_signing_in = matches!(sign_in, SignIn::Waiting { .. } | SignIn::NoKeyring);
        if !is_signing_in {
            let problem = Some(problem.to_owned());
            let sign_in = SignIn::SignedOut { problem };
            self.about.set_sign_in(&self.hub, sign_in);
        }
    }
}

/// An attempt to sign in.
struct SigningIn {
    task: AbortHandle,
    plain_text: watch::Sender<Option<bool>>,
}

/// All clients together are the user who signs in.
struct Clients {
    host: Arc<Host>,
    plain_text: watch::Receiver<Option<bool>>,
}

#[async_trait]
impl User for Clients {
    async fn show(&mut self, address: String, code: String) {
        let waiting = SignIn::Waiting { address, code };
        self.host.about.set_sign_in(&self.host.hub, waiting);
    }

    async fn allow_plain_text(&mut self) -> bool {
        if self.plain_text.borrow().is_none() {
            let asking = SignIn::NoKeyring;
            self.host.about.set_sign_in(&self.host.hub, asking);
        }
        let answer = self.plain_text.wait_for(Option::is_some).await;
        answer.is_ok_and(|answer| *answer == Some(true))
    }
}

fn signed_in(who: SignedIn) -> SignIn {
    SignIn::SignedIn {
        account: who.account,
        through: who.through,
    }
}

fn next_model(memory: &Memory) -> Option<ModelChoice> {
    let is_known = |choice: &&ModelChoice| {
        let mut models = memory.models.iter();
        memory.models.is_empty() || models.any(|info| info.id == choice.model)
    };
    let first = || Some(ModelChoice::new(memory.models.first()?, None));
    memory
        .model
        .as_ref()
        .filter(is_known)
        .cloned()
        .or_else(first)
}

fn show_folders(folders: &[std::path::PathBuf]) -> Vec<String> {
    let folders = folders.iter().map(|folder| folder.display().to_string());
    folders.collect()
}

pub struct Tools {
    by_name: HashMap<String, Arc<dyn Tool>>,
    specs: Arc<[ToolSpec]>,
}

impl Tools {
    fn new(tools: Vec<Arc<dyn Tool>>) -> Self {
        let specs = tools.iter().map(|tool| tool.spec().clone()).collect();
        let named = tools
            .into_iter()
            .map(|tool| (tool.spec().name.clone(), tool));
        Self {
            by_name: named.collect(),
            specs,
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.by_name.get(name).cloned()
    }
}
