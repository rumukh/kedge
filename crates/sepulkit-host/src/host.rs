//! Everything that the parts of the host share.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahp_types::state::ModelSelection;
use async_trait::async_trait;
use sepulkit_changes::{git::Git, others::Others};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::{
    agent::{Limits, ModelChoice, Setup, Trust},
    id::{GrantId, SessionId},
    model::{ModelErrorKind, ModelProvider},
    tool::{Instructions, Tool, ToolSpec},
};
use sepulkit_extensions::Ext;
use sepulkit_instructions::{Situation, SystemPrompt, UserFolders, on_the_way_to};
use sepulkit_link::{
    extension::{AboutDevice, HostState, Identity, SignIn, StillTrusted, Welcome},
    files,
    remote::{address::PORT, pairing::own_name},
};
use sepulkit_store::Store;
use sepulkit_tools::Ongoing;
use tokio::{
    runtime::Handle,
    sync::{Notify, Semaphore, watch},
    task::JoinHandle,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    Clean, Parts, Protect, WarmUp,
    ask::MOST_QUESTIONS,
    automations::Automations,
    choices::Choices,
    connection::Who,
    devices::Devices,
    extensions::{self, Extensions},
    finder::Finder,
    handover::Handover,
    hub::Hub,
    imports::Imports,
    models, network,
    notices::Notices,
    once::Once,
    rpc::Fault,
    said::Said,
    session::{Job, sent::SentFrom},
    sessions::Sessions,
    settings::{Memory, Remembered, Settings},
    shared::{About, Root},
    sign_in::{Account, SignedIn, User},
    updates::Updates,
    web::{MOST_PAGES, Search},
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
    pub settings: Settings,
    pub choices: Choices,
    pub imports: Imports,
    pub extensions: Extensions,
    pub automations: Automations,
    pub remembered: Remembered,
    pub handover: Handover,
    pub updates: Updates,
    /// The other devices that may connect.
    pub devices: Arc<Devices>,
    pub once: Arc<Once>,
    pub finder: Finder,
    pub said: Said,
    pub root: Root,
    pub about: About,
    pub notices: Notices,
    pub models: Arc<dyn ModelProvider>,
    pub search: Arc<dyn Search>,
    /// For those that read a page.
    pub pages: Semaphore,
    /// For those that ask a model a [single question](crate::ask).
    pub questions: Semaphore,
    pub tools: Tools,
    /// See [`Parts::ongoing`].
    pub ongoing: Ongoing,
    /// Makes the next call start faster.
    pub warm_up: WarmUp,
    /// See [`Parts::clean`].
    pub clean: Clean,
    limits: Limits,
    pub sessions: Sessions,
    /// What the agents do in the same projects.
    pub others: Others,
    /// Only for looking at what has changed.
    pub git: Git,
    /// See [`Parts::linger`].
    pub linger: Duration,
    /// See [`Parts::forget`].
    pub forget: Duration,
    /// See [`Parts::silence`].
    pub silence: Duration,
    /// See [`Parts::overtime`].
    pub overtime: Duration,
    /// See [`Parts::keep_content`].
    pub keep_content: Duration,
    /// The clients that are connected.
    pub connections: TaskTracker,
    /// Where models, tools and other slow things run. A tool that blocks its thread mustn't keep
    /// the host from answering.
    pub work: Handle,
    /// Fires when the host is about to end.
    pub stop: CancellationToken,
    account: Arc<dyn Account>,
    first_use: &'static str,
    shell: &'static str,
    user_folders: UserFolders,
    protect: Mutex<Protect>,
    signing_in: Mutex<Option<SigningIn>>,
    /// How often somebody has signed in or out. Only changed together with what `about` says.
    sign_ins: AtomicU64,
    ask_for_models: Notify,
    models_wanted: Mutex<ModelsWanted>,
}

/// For those who wait until there's a list of models.
#[derive(Default)]
struct ModelsWanted {
    /// How often somebody has wanted one.
    asked: u64,
    /// How many of them have an answer. A list or a failure only counts for those who had asked
    /// before the host did, because a moment later everything can be different.
    answered: u64,
    /// Why there are no models, as of the last answer.
    problem: String,
}

/// What a host has found in its folder.
pub struct Found {
    pub settings: Settings,
    pub choices: Choices,
    pub store: Store,
    pub remembered: Remembered,
    pub devices: Devices,
    pub handover: Handover,
}

impl Host {
    /// `folder` is where Sepulkit keeps everything.
    pub fn new(
        folder: &Path,
        found: Found,
        parts: Parts,
        (work, stop): (Handle, CancellationToken),
    ) -> Result<Self, sepulkit_store::StoreError> {
        let Found {
            settings,
            choices,
            store,
            remembered,
            devices,
            handover,
        } = found;
        let sessions = store.list()?.len();
        let memory = remembered.get();
        let imports = Imports::new(&store, folder, parts.copilot.as_deref(), &memory.models);
        let identity = Identity {
            instance: uuid::Uuid::new_v4(),
            version: env!("CARGO_PKG_VERSION").into(),
            process: std::process::id(),
        };
        // Higher than every number of an earlier host, as long as none has sent more than a
        // thousand actions in every millisecond of its life.
        let first = crate::session::now().0 * 1000;
        let hub = Arc::new(Hub::new(first, stop.clone()));
        let extensions = extensions::Parts {
            programs: parts.programs,
            access: parts.access,
            are_off: !settings.extensions,
            linger: parts.linger,
        };
        let extensions = Extensions::new(&store, folder, hub.clone(), work.clone(), extensions)?;
        let mut tools = parts.tools;
        tools.push(Arc::new(Ext::new(extensions.all.clone())));
        let commands = parts.commands.clone();
        let allows_all = memory.allow_all;
        let allows_all = allows_all.is_some_and(|said| devices.check(said.by).is_ok());
        Ok(Self {
            root: Root::new(
                models::agent(&memory.models, memory.long_context()),
                sessions,
            ),
            about: About::new(HostState {
                identity: identity.clone(),
                sign_in: SignIn::Unknown,
                trusted_folders: show_folders(&memory.trusted_folders),
                model: memory.next_model().as_ref().map(models::selection),
                preparing: preparing(&memory, parts.first_use),
                importing: None,
                running: handover.about(),
                change: None,
                choices: Some(choices.show(&memory, None)),
                allows_all: Some(allows_all),
                last_change: None,
            }),
            notices: Notices::new(),
            identity,
            hub,
            store,
            settings,
            choices,
            imports,
            extensions,
            automations: Automations::new(parts.commands, parts.clock, parts.look_at_clock),
            remembered,
            handover,
            updates: Updates::default(),
            devices: devices.into(),
            once: Arc::default(),
            finder: Finder::default(),
            said: Said::default(),
            models: parts.models,
            search: parts.search,
            pages: Semaphore::new(MOST_PAGES),
            questions: Semaphore::new(MOST_QUESTIONS),
            tools: Tools::new(tools),
            ongoing: parts.ongoing,
            warm_up: parts.warm_up,
            clean: parts.clean,
            limits: parts.limits,
            sessions: Sessions::default(),
            others: Others::default(),
            git: Arc::new(move || commands.program("git")),
            linger: parts.linger,
            forget: parts.forget,
            silence: parts.silence,
            overtime: parts.overtime,
            keep_content: parts.keep_content,
            connections: TaskTracker::new(),
            work,
            stop,
            account: parts.account,
            first_use: parts.first_use,
            shell: parts.shell,
            user_folders: parts.user_folders,
            protect: Mutex::new(parts.protect),
            signing_in: Mutex::default(),
            sign_ins: AtomicU64::new(0),
            ask_for_models: Notify::new(),
            models_wanted: Mutex::default(),
        })
    }

    /// What a client should know before everything else.
    pub async fn welcome(self: &Arc<Self>, who: &Who) -> Welcome {
        let device = match who {
            Who::Here => None,
            Who::Device(_) => {
                let port = self.devices.shown.get().network.port;
                Some(AboutDevice {
                    name: own_name(),
                    addresses: network::addresses_of(self, port.unwrap_or(PORT)).await,
                })
            }
        };
        let home = std::env::home_dir();
        Welcome {
            identity: self.identity.clone(),
            rights: who.rights(),
            home: home.map(|home| files::uri(&home)),
            path_style: Some(files::STYLE),
            device,
            silence: None,
        }
    }

    /// What an agent works with. Without a system prompt, it can't do anything yet.
    pub fn setup(&self, prompt: Option<SystemPrompt>) -> Setup {
        let (system, trust) = match prompt {
            Some(prompt) => (prompt.text, prompt.trust),
            None => ("".into(), Trust::new()),
        };
        Setup {
            system,
            trust,
            tools: self.tools.specs.clone(),
            earlier: self.tools.earlier.clone(),
            limits: self.limits.clone(),
        }
    }

    /// What the agent of this session is told first in this folder. The folder has to be one from
    /// [`real_path`](files::real_path). Without one, it's only what doesn't depend on that. Blocks for
    /// some milliseconds.
    pub fn system_prompt(
        &self,
        session: SessionId,
        folder: Option<&Path>,
        sent_from: Option<&SentFrom>,
    ) -> SystemPrompt {
        let date = jiff::Zoned::now().strftime("%Y-%m-%d").to_string();
        let folder = folder.unwrap_or(&self.user_folders.sepulkit);
        let scratch = self.store.scratch_path(session);
        self.in_situation(folder, sent_from, &date, |it| {
            let situation = Situation {
                scratch: &scratch,
                ..*it
            };
            SystemPrompt::new(&self.user_folders, &situation)
        })
    }

    /// Looks at the instructions from a session in this folder.
    pub fn in_situation<T>(
        &self,
        folder: &Path,
        sent_from: Option<&SentFrom>,
        date: &str,
        look: impl FnOnce(&Situation) -> T,
    ) -> T {
        look(&Situation {
            folder,
            users_folder: match sent_from {
                Some(it) => it.folder.as_deref(),
                None => Some(folder),
            },
            is_trusted: &|folder| self.remembered.is_trusted(folder),
            trusted_folders: &self.remembered.trusted_folders(),
            shell: self.shell,
            date,
            scratch: Path::new(""),
        })
    }

    /// What the agent in this folder has to follow at other places, except for what's in its system prompt
    /// or `known`. The folder has to be one from [`real_path`](files::real_path). Blocks.
    pub fn instructions(
        &self,
        folder: &Path,
        sent_from: Option<&SentFrom>,
        places: &[PathBuf],
        known: &BTreeSet<String>,
    ) -> Vec<Instructions> {
        if !self.remembered.is_trusted(folder) {
            return Vec::new();
        }
        let real = |place: &PathBuf| {
            let found = files::real_path(place);
            found.or_else(|gone| place.parent().map_or(Err(gone), files::real_path))
        };
        let places: Vec<PathBuf> = places.iter().filter_map(|it| real(it).ok()).collect();
        let found = self.in_situation(folder, sent_from, "", |it| {
            on_the_way_to(&self.user_folders, it, &places, known)
        });
        let found = found.into_iter().map(|it| Instructions {
            // Whoever has just read what a stranger wants still has to hear that it's from one.
            is_news: it.is_new && !(it.is_users && places.contains(&it.file)),
            is_users: it.is_users,
            file: it.file.to_string_lossy().into_owned(),
        });
        found.collect()
    }

    /// From now on, agents need the user's approval to change what the user's instructions and
    /// skills are at the moment. Blocks for some milliseconds.
    pub fn protect_user_files(&self) {
        // One session after the other, so that the newest list is the one that stays.
        let protect = self.protect.lock().unwrap_or_else(PoisonError::into_inner);
        protect(self.user_folders.files());
    }

    // Models.

    /// The model for a new session. If nobody knows any, for example right after the first start,
    /// this blocks until there's a list.
    pub fn default_model(&self) -> Result<ModelChoice, Fault> {
        self.wait_for_models(|memory| memory.next_model())
    }

    /// The one that somebody has chosen. This also blocks until there's a list, because without one, nobody can say
    /// that it doesn't exist. `long_context` counts if they don't say anything about it.
    pub fn choose_model(
        &self,
        selection: &ModelSelection,
        long_context: Option<bool>,
    ) -> Result<ModelChoice, Fault> {
        let memory =
            self.wait_for_models(|memory| (!memory.models.is_empty()).then_some(memory))?;
        let long_context = long_context.or(memory.long_context());
        models::choose(selection, &memory.models, long_context)
    }

    /// Returns what this finds in there, if need be once the list of models has come.
    fn wait_for_models<T>(&self, find: impl Fn(Memory) -> Option<T>) -> Result<T, Fault> {
        if let Some(found) = find(self.remembered.get()) {
            return Ok(found);
        }
        let start = Instant::now();
        let turn = {
            let mut wanted = self.models_wanted();
            wanted.asked += 1;
            wanted.asked
        };
        self.ask_for_models.notify_one();
        loop {
            // In this order, because the list is saved before anyone learns that it's there.
            let problem = {
                let wanted = self.models_wanted();
                (wanted.answered >= turn).then(|| wanted.problem.clone())
            };
            if let Some(found) = find(self.remembered.get()) {
                return Ok(found);
            }
            let problem = match problem {
                Some(problem) => problem,
                None if start.elapsed() > LONGEST_FIRST_LIST => {
                    "Sepulkit is still getting them, so try again in a moment.".into()
                }
                None if self.stop.is_cancelled() => "The host is about to end.".into(),
                None => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };
            let message = format!("Sepulkit doesn't know any models yet. {problem}");
            return Err(Fault::internal(message));
        }
    }

    /// What's known about the models may not be true any more.
    pub fn look_for_models(&self) {
        self.ask_for_models.notify_one();
    }

    fn models_wanted(&self) -> MutexGuard<'_, ModelsWanted> {
        let wanted = self.models_wanted.lock();
        wanted.unwrap_or_else(PoisonError::into_inner)
    }

    /// The model for the next new session. Blocks if it's another one.
    pub fn prefer(&self, model: ModelChoice) -> Result<(), Fault> {
        let changed = self.remembered.change(|memory| {
            // With other models, the user didn't see what this is.
            if model.has_long_context() {
                memory.long_context = model.long_context.or(memory.long_context);
            }
            memory.model = Some(model);
        });
        changed.map_err(not_saved)?;
        self.show_memory();
        Ok(())
    }

    /// What the user has chosen in Copilot, see [`Memory::copilot_long_context`]. Blocks if that's
    /// something else than before.
    pub fn follow_copilot(&self, long_context: bool) {
        let before = self.remembered.get().long_context();
        let change = |memory: &mut Memory| memory.copilot_long_context = Some(long_context);
        if let Err(error) = self.remembered.change(change) {
            // The next look finds it out again.
            tracing::warn!(%error, "couldn't remember what was chosen in Copilot");
        }
        if self.remembered.get().long_context() != before {
            self.show_memory();
            // It counts for those where nobody has chosen, too.
            self.sessions.tell_all(|| Job::ModelsChanged);
        }
    }

    /// Tells clients what the host remembers. Several things may change at once, so everyone looks
    /// at it only when nobody else is telling.
    fn show_memory(&self) {
        self.about.change(&self.hub, |state| {
            let memory = self.remembered.get();
            state.model = memory.next_model().as_ref().map(models::selection);
            state.trusted_folders = show_folders(&memory.trusted_folders);
            state.choices = Some(self.choices.show(&memory, self.imports.not_copied()));
        });
        self.root.set_agent(&self.hub, || {
            let memory = self.remembered.get();
            models::agent(&memory.models, memory.long_context())
        });
    }

    /// Tells clients what the user has chosen, and what it costs.
    pub fn show_choices(&self) {
        self.about.change(&self.hub, |state| {
            let memory = self.remembered.get();
            state.choices = Some(self.choices.show(&memory, self.imports.not_copied()));
        });
    }

    /// Keeps the list of models up to date. Runs as long as the host, whatever crashes in there.
    pub async fn follow_models(self: Arc<Self>) {
        while let Err(crash) = tokio::spawn(self.clone().keep_models_current()).await
            && crash.is_panic()
        {
            self.about.set_preparing(&self.hub, None);
            {
                let mut wanted = self.models_wanted();
                wanted.answered = wanted.asked;
                wanted.problem = "Something crashed. Sepulkit's log says more.".into();
            }
            tokio::time::sleep(FIRST_RETRY).await;
        }
    }

    async fn keep_models_current(self: Arc<Self>) {
        let mut retry = FIRST_RETRY;
        loop {
            let asked = self.models_wanted().asked;
            let sign_in = self.sign_in_number();
            let preparing = preparing(&self.remembered.get(), self.first_use);
            self.about.set_preparing(&self.hub, preparing);
            let answer = self.models.models().await;
            let (problem, pause) = match answer {
                Ok(models) => {
                    retry = FIRST_RETRY;
                    let host = self.clone();
                    let saved = tokio::task::spawn_blocking(move || {
                        let change = |memory: &mut Memory| memory.models.clone_from(&models);
                        let saved = host.remembered.change(change);
                        let long_context = host.remembered.get().long_context();
                        let agent = || models::agent(&models, long_context);
                        host.root.set_agent(&host.hub, agent);
                        host.imports.set_models(&models);
                        saved?;
                        host.show_memory();
                        // One of them may have a model that doesn't exist any more.
                        host.sessions.tell_all(|| Job::ModelsChanged);
                        Ok::<(), std::io::Error>(())
                    });
                    if let Ok(Err(error)) = saved.await {
                        tracing::warn!(%error, "couldn't remember the models");
                    }
                    self.is_signed_in_after_all().await;
                    (String::new(), MODELS_EVERY)
                }
                Err(error) => {
                    be_silent_if_ending();
                    tracing::warn!(%error, "couldn't get the list of models");
                    if error.kind == ModelErrorKind::SignInNeeded {
                        if self.about.get().sign_in != SignIn::Unknown {
                            self.sign_in_has_ended(sign_in, &error.message);
                        }
                        ("Sign in to get them.".into(), MODELS_EVERY)
                    } else {
                        let pause = retry;
                        retry = (retry * 2).min(LONGEST_RETRY);
                        (error.message, pause)
                    }
                }
            };
            self.about.set_preparing(&self.hub, None);
            {
                let mut wanted = self.models_wanted();
                wanted.answered = asked;
                wanted.problem = problem;
            }
            // Only now, because both need GitHub's runtime, and the models are more urgent.
            self.find_account().await;
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.ask_for_models.notified() => {}
            }
        }
    }

    // Folders.

    /// Blocks. If the user takes the trust in a folder back, the answer says whether they still trust it
    /// because of one above it.
    pub fn trust(
        self: &Arc<Self>,
        folder: &str,
        trusted: bool,
    ) -> Result<Option<StillTrusted>, Fault> {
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
        let (mut was_trusted, mut above) = (false, None);
        let changed = self.remembered.change(|memory| {
            was_trusted = memory.distrust(&real);
            if trusted {
                memory.trusted_folders.push(real.clone());
            } else {
                // The one that they've named may lead elsewhere by now.
                was_trusted |= memory.distrust(folder);
                above = memory.trusted_folder(&real).cloned();
            }
        });
        changed.map_err(not_saved)?;
        let still = above.map(|above| StillTrusted {
            folder: real.display().to_string(),
            because_of: above.display().to_string(),
        });
        if let (Some(still), false) = (&still, was_trusted) {
            return Err(Fault::invalid(format!(
                "You trust {} because you trust {}. Stop trusting that one instead.",
                still.folder, still.because_of
            )));
        }
        self.show_memory();
        self.sessions.tell_all(|| Job::TrustChanged);
        let is_trusted = |folder: &Path| self.remembered.is_trusted(folder);
        self.extensions.all.trust_changed(is_trusted);
        Ok(still)
    }

    // Signing in.

    /// Finds out who's signed in, unless that's known.
    async fn find_account(&self) {
        let is_unknown = || self.about.get().sign_in == SignIn::Unknown;
        if is_unknown() {
            let sign_in = self.ask_who_is_signed_in().await;
            // The user may have been faster.
            if is_unknown() {
                self.about.set_sign_in(&self.hub, sign_in);
            }
        }
    }

    async fn ask_who_is_signed_in(&self) -> SignIn {
        match self.account.find().await {
            Ok(Some(who)) => signed_in(who),
            Ok(None) => SignIn::SignedOut { problem: None },
            Err(problem) => {
                be_silent_if_ending();
                let problem = Some(problem);
                SignIn::SignedOut { problem }
            }
        }
    }

    /// `plain_text` says whether the token may be saved without a keyring, and `by` who wants this,
    /// see [`Devices::check`].
    pub fn sign_in(
        self: &Arc<Self>,
        plain_text: Option<bool>,
        by: Option<GrantId>,
    ) -> Result<(), Fault> {
        let mut signing_in = self.signing_in();
        // Only now, because `end_lost_sign_in` needs the lock, too.
        self.devices.check(by)?;
        let running = signing_in.as_ref().filter(|it| !it.task.is_finished());
        if let Some(running) = running {
            if let Some(answer) = plain_text {
                let _ = running.plain_text.send(Some(answer));
            }
            return Ok(());
        }
        let before = self.about.get().sign_in;
        // Someone who shares the sign-in of another program may want one of their own.
        if matches!(before, SignIn::SignedIn { through: None, .. }) {
            return Ok(());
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
            match host.account.sign_in(&mut client).await {
                Ok(who) => host.set_new_sign_in(signed_in(who)),
                Err(problem) => {
                    be_silent_if_ending();
                    let problem = Some(problem);
                    let failed = SignIn::SignedOut { problem };
                    host.about.set_sign_in(&host.hub, failed);
                    // The sign-in from before may still work.
                    host.show_who_is_signed_in().await;
                }
            }
            host.ask_for_models.notify_one();
        });
        *signing_in = Some(SigningIn {
            task,
            plain_text,
            by,
        });
        Ok(())
    }

    pub async fn sign_out(&self) -> Result<(), Fault> {
        // This also ends an attempt to sign in. Until all of it is gone, it's in the way.
        let signing_in = self.signing_in().take();
        let had_begun = signing_in.as_ref().is_some_and(|it| !it.task.is_finished());
        if let Some(signing_in) = signing_in {
            signing_in.end().await;
        }
        let signed_out = self.account.sign_out().await;
        if signed_out == Ok(false) && !had_begun {
            // Nothing has changed. Asking again could take long, see `Parts::first_use`.
            return Ok(());
        }
        // Also after a failure, because the attempt has ended.
        self.look_who_is_signed_in().await;
        signed_out.map(drop).map_err(Fault::internal)
    }

    /// Ends an attempt to sign in if it's from a device that may not do this any more. Its user
    /// could still enter the code. Returns whether there was one.
    pub async fn end_lost_sign_in(self: &Arc<Self>) -> bool {
        let is_lost = |it: &mut SigningIn| self.devices.check(it.by).is_err();
        let signing_in = self.signing_in().take_if(is_lost);
        let Some(signing_in) = signing_in.filter(|it| !it.task.is_finished()) else {
            return false;
        };
        tracing::info!("a lost device was signing in, so that's over");
        signing_in.end().await;
        // Nobody has to wait for that.
        let host = self.clone();
        self.work
            .spawn(async move { host.look_who_is_signed_in().await });
        true
    }

    /// After an attempt to sign in has ended, or somebody has signed out.
    async fn look_who_is_signed_in(&self) {
        let sign_in = self.ask_who_is_signed_in().await;
        {
            let signing_in = self.signing_in();
            // Somebody may have started over in the meantime, and clients show that.
            if signing_in.as_ref().is_none_or(|it| it.task.is_finished()) {
                self.set_new_sign_in(sign_in);
            }
        }
        self.ask_for_models.notify_one();
    }

    fn set_new_sign_in(&self, sign_in: SignIn) {
        self.about.change(&self.hub, |state| {
            self.sign_ins.fetch_add(1, Ordering::Relaxed);
            state.sign_in = sign_in;
        });
    }

    /// Whoever asks the server should remember this, for [`Host::sign_in_has_ended`].
    pub fn sign_in_number(&self) -> u64 {
        self.sign_ins.load(Ordering::Relaxed)
    }

    fn signing_in(&self) -> MutexGuard<'_, Option<SigningIn>> {
        let signing_in = self.signing_in.lock();
        signing_in.unwrap_or_else(PoisonError::into_inner)
    }

    fn is_signing_in(&self) -> bool {
        let signing_in = self.signing_in();
        signing_in.as_ref().is_some_and(|it| !it.task.is_finished())
    }

    /// The server doesn't accept the credentials of this sign-in any more.
    pub fn sign_in_has_ended(&self, number: u64, problem: &str) {
        // Whoever signs in at the moment already knows.
        if self.is_signing_in() {
            return;
        }
        self.about.change(&self.hub, |state| {
            // The user may have signed in again before the server has answered.
            if self.sign_in_number() == number {
                let problem = Some(problem.to_owned());
                state.sign_in = SignIn::SignedOut { problem };
            }
        });
    }

    /// The server has just accepted our credentials, wherever they come from.
    async fn is_signed_in_after_all(&self) {
        let is_wrong = matches!(self.about.get().sign_in, SignIn::SignedOut { .. });
        if is_wrong && !self.is_signing_in() {
            self.show_who_is_signed_in().await;
        }
    }

    /// If somebody is.
    async fn show_who_is_signed_in(&self) {
        let sign_in = self.ask_who_is_signed_in().await;
        if matches!(sign_in, SignIn::SignedIn { .. }) {
            self.about.set_sign_in(&self.hub, sign_in);
        }
    }
}

/// What the user should know while the host doesn't know any models.
fn preparing(memory: &Memory, first_use: &str) -> Option<String> {
    memory.models.is_empty().then(|| first_use.to_owned())
}

pub fn not_saved(error: std::io::Error) -> Fault {
    Fault::internal(format!("The change couldn't be saved: {error}."))
}

/// An attempt to sign in.
struct SigningIn {
    task: JoinHandle<()>,
    plain_text: watch::Sender<Option<bool>>,
    /// Who has begun it.
    by: Option<GrantId>,
}

impl SigningIn {
    /// Returns when all of it is gone.
    async fn end(self) {
        self.task.abort();
        let _ = self.task.await;
    }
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

fn show_folders(folders: &[std::path::PathBuf]) -> Vec<String> {
    let folders = folders.iter().map(|folder| folder.display().to_string());
    folders.collect()
}

pub struct Tools {
    by_name: HashMap<String, Arc<dyn Tool>>,
    specs: Arc<[ToolSpec]>,
    /// See [`Tool::earlier`].
    earlier: Arc<[ToolSpec]>,
}

impl Tools {
    fn new(tools: Vec<Arc<dyn Tool>>) -> Self {
        let specs = tools.iter().map(|tool| tool.spec().clone()).collect();
        let earlier = tools.iter().flat_map(|tool| tool.earlier().to_vec());
        let earlier = earlier.collect();
        let named = tools
            .into_iter()
            .map(|tool| (tool.spec().name.clone(), tool));
        Self {
            by_name: named.collect(),
            specs,
            earlier,
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.by_name.get(name).cloned()
    }
}
