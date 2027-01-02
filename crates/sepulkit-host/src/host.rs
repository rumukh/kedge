//! Everything that the parts of the host share.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ahp_types::state::ModelSelection;
use async_trait::async_trait;
use futures_util::future::join_all;
use sepulkit_changes::{git::Git, others::Others};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::{
    agent::{Limits, ModelChoice, Setup, Trust},
    id::{GrantId, SessionId},
    model::{ModelErrorKind, ModelInfo, ModelProvider},
    tool::Instructions,
};
use sepulkit_instructions::{Situation, SystemPrompt, UserFolders, on_the_way_to};
use sepulkit_link::{
    extension::{AboutDevice, HostState, Identity, SignIn, StillTrusted, Welcome},
    files,
    place::saved_in,
    remote::{address::PORT, pairing::own_name},
    sources::{FindModels, FoundModels},
};
use sepulkit_saved::Store as Saved;
use sepulkit_store::Store;
use sepulkit_tools::{Hidden, Locks, Ongoing};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, watch},
    task::JoinHandle,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    Clean, Parts, Protect, WarmUp,
    ask::MOST_QUESTIONS,
    automations::Automations,
    chats::Chats,
    choices::Choices,
    connection::Who,
    devices::Devices,
    extensions::{self, Extensions},
    finder::Finder,
    handover::Handover,
    hub::Hub,
    imports::Imports,
    keys::{self, Keys, Offer},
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
    sources::{Nobody, Problem, Source, Sources},
    tools::Tools,
    updates::Updates,
    web::{MOST_PAGES, Search},
};

/// How often the host asks each source which models there are.
const MODELS_EVERY: Duration = Duration::from_secs(3600);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(300);

/// Why there are no models of Copilot.
const SIGN_IN_FIRST: &str = "Sign in to get them.";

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
    pub chats: Chats,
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
    pub sources: Sources,
    /// See [`Parts::offers`].
    pub offers: Vec<Offer>,
    pub keys: Keys,
    /// What nobody gets to see: the keys of the user.
    pub hidden: Hidden,
    pub search: Arc<dyn Search>,
    /// For those that read a page.
    pub pages: Semaphore,
    /// For those that ask a model a [single question](crate::ask).
    pub questions: Semaphore,
    pub tools: Tools,
    /// See [`Parts::ongoing`].
    pub ongoing: Ongoing,
    /// See [`Parts::locks`].
    locks: Arc<Locks>,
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
    /// What agents have thrown away, and what was in files before somebody has taken something back there.
    pub saved: Saved,
    /// Locked while somebody does that.
    pub undoing: Mutex<()>,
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
    /// Whoever looks after what changes in a session, as long as they're at work.
    pub looks: TaskTracker,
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
}

/// What a host has found in its folder.
pub struct Found {
    pub settings: Settings,
    pub choices: Choices,
    pub store: Store,
    pub remembered: Remembered,
    pub devices: Devices,
    pub handover: Handover,
    /// Has the keys of the user already.
    pub hidden: Hidden,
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
            hidden,
        } = found;
        let sessions = store.list()?.len();
        let sources = Sources::new(parts.models, parts.sources);
        let keys = Keys::new(folder);
        let added = remembered.get().added_sources;
        keys.delete_others(&added);
        for added in added {
            match keys::open(&parts.offers, &keys, &hidden, &added.id) {
                Some(source) => drop(sources.put(source)),
                // A newer version knows it.
                None => tracing::warn!(source = added.id, "this version doesn't know this source"),
            }
        }
        remembered.set_sources(sources.ids());
        let memory = remembered.get();
        let imports = Imports::new(&store, folder, parts.copilot.as_deref(), &memory.models);
        let chats = Chats::new(folder, parts.copilot.as_deref());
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
        let tools = Tools::new(parts.tools, extensions.all.clone());
        let commands = parts.commands.clone();
        let allows_all = memory.allow_all;
        let allows_all = allows_all.is_some_and(|said| devices.check(said.by).is_ok());
        Ok(Self {
            root: Root::new(
                models::agent(memory.shown_models(), memory.long_context()),
                sessions,
            ),
            about: About::new(HostState {
                identity: identity.clone(),
                sign_in: SignIn::Unknown,
                sources: sources.show(&memory),
                offers: keys::left(&parts.offers, &sources),
                trusted_folders: show_folders(&memory.trusted_folders),
                model: memory.next_model().as_ref().map(models::selection),
                preparing: preparing(&sources, &memory, parts.first_use),
                importing: None,
                running: handover.about(),
                change: None,
                choices: Some(choices.show(&memory, None)),
                allows_all: Some(allows_all),
                locks_strangers: parts.locks.are_on(),
                has_chats: true,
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
            chats,
            remembered,
            handover,
            updates: Updates::default(),
            devices: devices.into(),
            once: Arc::default(),
            finder: Finder::default(),
            said: Said::default(),
            sources,
            offers: parts.offers,
            keys,
            hidden,
            search: parts.search,
            pages: Semaphore::new(MOST_PAGES),
            questions: Semaphore::new(MOST_QUESTIONS),
            tools,
            ongoing: parts.ongoing,
            locks: parts.locks,
            warm_up: parts.warm_up,
            clean: parts.clean,
            limits: parts.limits,
            sessions: Sessions::default(),
            others: Others::default(),
            git: Arc::new(move || commands.program("git")),
            saved: Saved::new(saved_in(folder)),
            undoing: Mutex::default(),
            linger: parts.linger,
            forget: parts.forget,
            silence: parts.silence,
            overtime: parts.overtime,
            keep_content: parts.keep_content,
            connections: TaskTracker::new(),
            looks: TaskTracker::new(),
            work,
            stop,
            account: parts.account,
            first_use: parts.first_use,
            shell: parts.shell,
            user_folders: parts.user_folders,
            protect: Mutex::new(parts.protect),
            signing_in: Mutex::default(),
            sign_ins: AtomicU64::new(0),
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
        let is_locked = prompt.as_ref().is_some_and(|prompt| prompt.is_locked);
        let (system, trust) = match prompt {
            Some(prompt) => (prompt.text, prompt.trust),
            None => ("".into(), Trust::new()),
        };
        self.tools
            .setup(system, trust, self.limits.clone(), is_locked)
    }

    /// Whether commands are locked in here if the user doesn't trust the folder, and if that's possible. Blocks for less
    /// than a millisecond, and so does the next one.
    pub fn locks(&self, folder: &Path, allows_all: bool) -> bool {
        // If they're off, nobody looks at anything for that.
        self.locks.are_on()
            && (!allows_all || self.settings.lock_with_allow_all)
            && !self.chats.are_in(folder)
            && !self
                .remembered
                .trusts_part_of(folder, |it| self.chats.find(it).is_some())
    }

    /// Whether it's possible at the moment.
    pub fn can_lock(&self, folder: &Path) -> bool {
        self.locks.temporary_in(folder).is_some() && self.locks(folder, false)
    }

    /// What the agent of this session is told first in this folder. The folder has to be one from
    /// [`real_path`](files::real_path). Without one, it's only what doesn't depend on that. Blocks for
    /// some milliseconds.
    pub fn system_prompt(
        &self,
        session: SessionId,
        folder: Option<&Path>,
        sent_from: Option<&SentFrom>,
        allows_all: bool,
    ) -> SystemPrompt {
        let date = jiff::Zoned::now().strftime("%Y-%m-%d").to_string();
        let may_lock = folder.is_some_and(|it| {
            !self.is_trusted(it) && self.locks.can(it) && self.locks(it, allows_all)
        });
        let folder = folder.unwrap_or(&self.user_folders.sepulkit);
        let scratch = self.store.scratch_path(session);
        self.in_situation(folder, sent_from, &date, |it| {
            let situation = Situation {
                scratch: &scratch,
                is_locked: may_lock,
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
        let is_chat = self.chats.find(folder).is_some();
        look(&Situation {
            folder,
            is_chat,
            users_folder: match sent_from {
                Some(it) => it.folder.as_deref(),
                None => (!is_chat).then_some(folder),
            },
            is_trusted: &|folder| self.is_trusted(folder),
            trusted_folders: &self.remembered.trusted_folders(),
            is_locked: false,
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
        if !self.is_trusted(folder) {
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
        self.wait_for_models(self.sources.all(), |memory| memory.next_model())
    }

    /// The same for what an agent or an automation starts that began with this source, see
    /// [`Memory::next_model_of`]. If that has no models any more, the user has gone somewhere else, and this goes
    /// with them.
    pub fn usual_model_of(&self, source: Option<&str>) -> Result<ModelChoice, Fault> {
        let usual = self.remembered.get().next_model_of(source);
        usual.map_or_else(|| self.default_model(), Ok)
    }

    /// The one that somebody has chosen. This also blocks until there's a list, because without one, nobody can say
    /// that it doesn't exist. `long_context` counts if they don't say anything about it.
    pub fn choose_model(
        &self,
        selection: &ModelSelection,
        long_context: Option<bool>,
    ) -> Result<ModelChoice, Fault> {
        let source = self.sources.of(&selection.id);
        let memory = self.wait_for_models([source.clone()], |memory| {
            memory.knows_source_of(&selection.id).then_some(memory)
        })?;
        let long_context = long_context.or(memory.long_context());
        let known = memory.models_of(source.id.as_deref());
        let choice = models::choose(selection, known, long_context)?;
        self.note_used(&choice.model);
        Ok(choice)
    }

    /// Also finds those that aren't in the list that clients have.
    pub fn find_models(&self, wanted: &FindModels) -> FoundModels {
        let memory = self.remembered.get();
        let text = wanted.text.to_lowercase();
        let fits = |info: &&ModelInfo| {
            let about = format!("{} {}", info.id, info.name).to_lowercase();
            text.split_whitespace().all(|word| about.contains(word))
        };
        let found: Vec<_> = memory.all_models().filter(fits).collect();
        let most = usize::try_from(wanted.most).unwrap_or(usize::MAX);
        let shown = found.iter().take(most);
        let models = shown.map(|info| models::show(info, memory.long_context()));
        FoundModels {
            models: models.collect(),
            more: u32::try_from(found.len().saturating_sub(most)).unwrap_or(u32::MAX),
        }
    }

    /// If clients haven't had this one in their list, they get it now.
    fn note_used(&self, model: &str) {
        let mut is_new = false;
        let change = |memory: &mut Memory| is_new = memory.use_model(model);
        if let Err(error) = self.remembered.change(change) {
            tracing::warn!(%error, "couldn't remember which model was used");
        }
        if is_new {
            self.show_memory();
        }
    }

    /// Returns what this finds in there, if need be once one of these sources has said what it has.
    fn wait_for_models<T>(
        &self,
        sources: impl IntoIterator<Item = Arc<Source>>,
        find: impl Fn(Memory) -> Option<T>,
    ) -> Result<T, Fault> {
        if let Some(found) = find(self.remembered.get()) {
            return Ok(found);
        }
        let start = Instant::now();
        let sources = sources.into_iter().map(|source| {
            let turn = source.want();
            (source, turn)
        });
        let sources: Vec<_> = sources.collect();
        let answer = |(source, turn): &(Arc<Source>, u64)| {
            let problem = source.answer(*turn)?;
            Some(match sources.len() {
                1 => problem,
                _ => format!("{}: {problem}", source.name),
            })
        };
        loop {
            // In this order, because the list is saved before anyone learns that it's there.
            let problems: Option<Vec<String>> = sources.iter().map(answer).collect();
            if let Some(found) = find(self.remembered.get()) {
                return Ok(found);
            }
            let problem = match problems {
                Some(problems) => problems.join(" "),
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

    /// What's known about this one may not be true any more.
    pub fn look_at_model(&self, id: &str) {
        self.sources.of(id).ask.notify_one();
    }

    /// Who answers for this model.
    pub fn provider_of(&self, model: &str) -> Arc<dyn ModelProvider> {
        let source = self.sources.of(model);
        if self.remembered.get().has_lost_source_of(model) {
            Arc::new(Nobody::instead_of(model))
        } else if source.is_copilot() && !self.wants_copilot() {
            Arc::new(Nobody::without_sign_in())
        } else {
            source.models.clone()
        }
    }

    /// For Copilot, GitHub's own program has to be downloaded. So that only happens if somebody wants it.
    pub fn wants_copilot(&self) -> bool {
        let is_signed_in = matches!(self.about.get().sign_in, SignIn::SignedIn { .. });
        is_signed_in || wants_copilot(&self.sources, &self.remembered.get())
    }

    /// The model for the next new session. Blocks if it's another one.
    pub fn prefer(&self, model: ModelChoice) -> Result<(), Fault> {
        let changed = self.remembered.change(|memory| {
            // With other models, the user didn't see what this is.
            if model.has_long_context() {
                memory.long_context = model.long_context.or(memory.long_context);
            }
            memory.prefer(model);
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
    pub fn show_memory(&self) {
        self.about.change(&self.hub, |state| {
            let memory = self.remembered.get();
            state.model = memory.next_model().as_ref().map(models::selection);
            state.trusted_folders = show_folders(&memory.trusted_folders);
            state.choices = Some(self.choices.show(&memory, self.imports.not_copied()));
        });
        self.root.set_agent(&self.hub, || {
            let memory = self.remembered.get();
            models::agent(memory.shown_models(), memory.long_context())
        });
    }

    /// Tells clients what the user has chosen, and what it costs.
    pub fn show_choices(&self) {
        self.about.change(&self.hub, |state| {
            let memory = self.remembered.get();
            state.choices = Some(self.choices.show(&memory, self.imports.not_copied()));
        });
    }

    /// Keeps the lists of models up to date. Runs as long as the host, whatever crashes in there.
    pub async fn follow_models(self: Arc<Self>) {
        let sources = self.sources.all().into_iter();
        join_all(sources.map(|source| self.clone().follow(source, false))).await;
    }

    /// The same for one of them, as long as it's there. Its list can be `fresh`.
    pub async fn follow(self: Arc<Self>, source: Arc<Source>, mut is_fresh: bool) {
        loop {
            let following = self.clone().keep_current(source.clone(), is_fresh);
            let following = source.end.clone().run_until_cancelled_owned(following);
            let crashed = tokio::spawn(following).await;
            if !crashed.is_err_and(|crash| crash.is_panic()) {
                return;
            }
            is_fresh = false;
            let problem = "Something crashed. Sepulkit's log says more.";
            source.has_answered(source.is_asked(), Some(problem.into()));
            self.show_sources();
            tokio::time::sleep(FIRST_RETRY).await;
        }
    }

    async fn keep_current(self: Arc<Self>, source: Arc<Source>, is_fresh: bool) {
        let mut retry = FIRST_RETRY;
        if is_fresh {
            tokio::select! {
                () = tokio::time::sleep(MODELS_EVERY) => {}
                () = source.ask.notified() => {}
            }
        }
        loop {
            let asked = source.is_asked();
            if source.is_copilot() && !self.wants_copilot() {
                source.has_answered(asked, Some(SIGN_IN_FIRST.into()));
                self.show_sources();
                source.ask.notified().await;
                continue;
            }
            let sign_in = self.sign_in_number();
            self.show_sources();
            let (problem, pause) = match source.models.models().await {
                Ok(models) => {
                    retry = FIRST_RETRY;
                    self.remember_models(&source, models).await;
                    (None, MODELS_EVERY)
                }
                Err(error) => {
                    be_silent_if_ending();
                    tracing::warn!(from = source.name, %error, "couldn't get the list of models");
                    match error.kind {
                        ModelErrorKind::SignInNeeded => {
                            if self.forgets_copilot().await {
                                continue;
                            }
                            if self.about.get().sign_in != SignIn::Unknown {
                                self.sign_in_has_ended(sign_in, &error.message);
                            }
                            (Some(SIGN_IN_FIRST.into()), MODELS_EVERY)
                        }
                        // That's up to the user, too.
                        ModelErrorKind::NotAllowed if !source.is_copilot() => {
                            let needs_key = source.keys.is_some();
                            let text = error.message;
                            (Some(Problem { text, needs_key }), MODELS_EVERY)
                        }
                        _ => {
                            let pause = retry;
                            retry = (retry * 2).min(LONGEST_RETRY);
                            (Some((&*error.message).into()), pause)
                        }
                    }
                }
            };
            if source.is_copilot() && problem.is_none() {
                self.is_signed_in_after_all().await;
            }
            source.has_answered(asked, problem);
            self.show_sources();
            if source.is_copilot() {
                // Only now, because both need GitHub's runtime, and the models are more urgent.
                self.find_account().await;
            }
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = source.ask.notified() => {}
            }
        }
    }

    /// Tells clients how it goes with the lists.
    pub fn show_sources(&self) {
        self.about.change(&self.hub, |state| {
            let memory = self.remembered.get();
            state.preparing = preparing(&self.sources, &memory, self.first_use);
            state.sources = self.sources.show(&memory);
            state.offers = keys::left(&self.offers, &self.sources);
        });
    }

    async fn remember_models(self: &Arc<Self>, source: &Arc<Source>, models: Vec<ModelInfo>) {
        let (host, source) = (self.clone(), source.clone());
        let saved = tokio::task::spawn_blocking(move || {
            let change = |memory: &mut Memory| {
                // The user may have removed it in the meantime.
                if !source.end.is_cancelled() {
                    memory.set_models(source.id.as_deref(), models.clone());
                }
            };
            let saved = host.remembered.change(change);
            // Clients get them, even if they couldn't be saved.
            host.root.set_agent(&host.hub, || {
                let mut memory = host.remembered.get();
                change(&mut memory);
                models::agent(memory.shown_models(), memory.long_context())
            });
            if source.is_copilot() {
                host.imports.set_models(&models);
            }
            saved?;
            host.show_memory();
            // One of them may have a model that doesn't exist any more.
            host.sessions.tell_all(|| Job::ModelsChanged);
            Ok::<(), std::io::Error>(())
        });
        if let Ok(Err(error)) = saved.await {
            tracing::warn!(%error, "couldn't remember the models");
        }
    }

    /// GitHub only answers after a sign-in. If the user has signed out, maybe before there was any other source,
    /// Copilot's models are only left in the list from that time. So they go.
    async fn forgets_copilot(self: &Arc<Self>) -> bool {
        let is_wanted = !self.sources.has_others() || self.remembered.get().wants_copilot;
        if is_wanted || !matches!(self.account.find().await, Ok(None)) {
            return false;
        }
        let copilot = self.sources.copilot();
        self.remember_models(copilot, Vec::new()).await;
        // Whatever was wrong with the last sign-in doesn't matter any more.
        self.about.change(&self.hub, |state| {
            if let SignIn::SignedOut { problem } = &mut state.sign_in {
                *problem = None;
            }
        });
        !self.wants_copilot()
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
        // An earlier version may have asked about it.
        let was_asked = self.remembered.is_trusted(&real);
        if !trusted && self.chats.find(&real).is_some() && !was_asked {
            return Err(Fault::invalid(
                "This folder is only for a chat. What's in there comes from its agent, so it always counts as trusted.",
            ));
        }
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
        let is_trusted = |folder: &Path| self.is_trusted(folder);
        self.extensions.all.trust_changed(is_trusted);
        Ok(still)
    }

    // Signing in.

    /// Finds out who's signed in, unless that's known.
    async fn find_account(self: &Arc<Self>) {
        let is_unknown = || self.about.get().sign_in == SignIn::Unknown;
        if is_unknown() {
            let sign_in = self.ask_who_is_signed_in().await;
            // The user may have been faster.
            if is_unknown() {
                self.about.set_sign_in(&self.hub, sign_in);
            }
        }
    }

    async fn ask_who_is_signed_in(self: &Arc<Self>) -> SignIn {
        match self.account.find().await {
            Ok(Some(who)) => {
                self.remember_copilot(true).await;
                signed_in(who)
            }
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
                Ok(who) => {
                    host.remember_copilot(true).await;
                    host.set_new_sign_in(signed_in(who));
                }
                Err(problem) => {
                    be_silent_if_ending();
                    let problem = Some(problem);
                    let failed = SignIn::SignedOut { problem };
                    host.about.set_sign_in(&host.hub, failed);
                    // The sign-in from before may still work.
                    host.show_who_is_signed_in().await;
                }
            }
            host.sources.copilot().ask.notify_one();
        });
        *signing_in = Some(SigningIn {
            task,
            plain_text,
            by,
        });
        Ok(())
    }

    pub async fn sign_out(self: &Arc<Self>) -> Result<(), Fault> {
        // This also ends an attempt to sign in. Until all of it is gone, it's in the way.
        let signing_in = self.signing_in().take();
        let had_begun = signing_in.as_ref().is_some_and(|it| !it.task.is_finished());
        if let Some(signing_in) = signing_in {
            signing_in.end().await;
        }
        let signed_out = self.account.sign_out().await;
        if signed_out == Ok(true) {
            self.remember_copilot(false).await;
        }
        if signed_out == Ok(false) && !had_begun {
            // Nothing has changed. Asking again could take long, see `Parts::first_use`. But if the sign-in of
            // another program has ended, they've just said that they don't need it any more.
            let is_signed_in = matches!(self.about.get().sign_in, SignIn::SignedIn { .. });
            if self.sources.has_others() && !is_signed_in {
                self.remember_copilot(false).await;
                self.look_who_is_signed_in().await;
            }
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

    /// After an attempt to sign in has ended, or somebody has signed out. The sign-in of another program may
    /// count again.
    async fn look_who_is_signed_in(self: &Arc<Self>) {
        let sign_in = match self.wants_copilot() {
            true => self.ask_who_is_signed_in().await,
            false => SignIn::SignedOut { problem: None },
        };
        {
            let signing_in = self.signing_in();
            // Somebody may have started over in the meantime, and clients show that.
            if signing_in.as_ref().is_none_or(|it| it.task.is_finished()) {
                self.set_new_sign_in(sign_in);
            }
        }
        self.sources.copilot().ask.notify_one();
    }

    /// See [`Memory::wants_copilot`].
    async fn remember_copilot(self: &Arc<Self>, is_wanted: bool) {
        let host = self.clone();
        let saved = tokio::task::spawn_blocking(move || {
            let change = |memory: &mut Memory| memory.wants_copilot = is_wanted;
            host.remembered.change(change)
        });
        if let Ok(Err(error)) = saved.await {
            tracing::warn!(%error, "couldn't remember whether the user wants Copilot");
        }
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
        // Whoever signs in at the moment already knows. And who has never wanted to has only met an old session.
        if self.is_signing_in() || !self.wants_copilot() {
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
    async fn is_signed_in_after_all(self: &Arc<Self>) {
        let is_wrong = matches!(self.about.get().sign_in, SignIn::SignedOut { .. });
        if is_wrong && !self.is_signing_in() {
            self.show_who_is_signed_in().await;
        }
    }

    /// If somebody is.
    async fn show_who_is_signed_in(self: &Arc<Self>) {
        if !self.wants_copilot() {
            return;
        }
        let sign_in = self.ask_who_is_signed_in().await;
        if matches!(sign_in, SignIn::SignedIn { .. }) {
            self.about.set_sign_in(&self.hub, sign_in);
        }
    }
}

/// What the user should know while the host doesn't know any models, and finds out which there are.
fn preparing(sources: &Sources, memory: &Memory, first_use: &str) -> Option<String> {
    if memory.all_models().next().is_some() {
        return None;
    }
    let all = sources.all();
    let mut asked = all.iter().filter(|source| source.is_on_its_way());
    asked.find_map(|source| match source.is_copilot() {
        true => wants_copilot(sources, memory).then(|| first_use.to_owned()),
        false => Some(format!("Getting the models from {}.", source.name)),
    })
}

fn wants_copilot(sources: &Sources, memory: &Memory) -> bool {
    !sources.has_others() || memory.wants_copilot || !memory.models.is_empty()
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
