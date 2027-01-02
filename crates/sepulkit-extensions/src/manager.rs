//! Which version of each extension counts, and everything that others can do with extensions.
//!
//! What's on disk decides. Every change goes there first, and then [`Inner::reload`] makes it so in
//! here: the version before ends what it has begun, and the new one starts when somebody needs it.
//! So nothing runs for an extension that nobody uses, and a crash at any point leaves a version that
//! counts.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use futures_util::future::{BoxFuture, join_all};
use sepulkit_contain::be_silent_if_ending;
use sepulkit_core::{
    id::{ExecutionId, GrantId, SessionId},
    time::Timestamp,
};
use sepulkit_extension_messages::{
    Answer, Author, Confirmation, Event, Failure, FailureKind, HookName, Listed, ListedStatus,
    ListedVersion, Manifest, Needs, PanelSpec, PanelState, Setback, Task, parts::Part, quoted,
};
use sepulkit_store::{
    Care,
    extensions::{Extensions as Store, Installed, SavedState, VersionInfo},
};
use sepulkit_tools::{Access, Kept};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use tokio::{runtime::Handle, sync::oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    changes::describe_changes,
    fetch::{self, Hidden},
    process::Process,
    publish::{Prepared, Unfit},
    runner::{
        Command, End, LateState, MEMORY, Outcome, Progress, Rest, Rows, Runner, RunnerId, Start,
        Trouble, Version,
    },
    secrets::Secrets,
    wishes::{self, Asking, Outside},
};

/// For this long after a version was published, a single failure is enough to go back. Afterwards
/// it has shown that it works, and it takes [`MOST_FAILURES`] within this time.
const TRIAL: Duration = Duration::from_secs(10 * 60);
const MOST_FAILURES: usize = 3;

const TOOL: Duration = Duration::from_secs(10 * 60);
const ACTION: Duration = Duration::from_secs(60);
/// The agent waits for these.
const HOOK: Duration = Duration::from_secs(10);
const QUESTION: Duration = Duration::from_secs(10);
const DRAWING: Duration = Duration::from_secs(5);

const LOG: usize = 200;
/// How far back an extension can see what agents have cost.
const MOST_DAYS: f64 = 366.0;
/// How many rows a list has if nobody has asked for others.
const FIRST_ROWS: u32 = 100;
/// How many rows of a list can be described at once.
const MOST_ROWS: usize = 500;

const NOT_WITH_THIS: &str = "It doesn't work with this version of Sepulkit: ";
/// What 0.8.0 and earlier ones say if they don't know what a version needs.
const OF_ANOTHER: [&str; 2] = [
    "It doesn't work with the new version of Sepulkit",
    "Could not find export",
];

/// Sepulkit's own programs for extensions.
#[derive(Clone, Debug)]
pub struct Programs {
    pub engine: PathBuf,
    pub builder: PathBuf,
    /// Sepulkit's app, which draws pictures of panels. It isn't on every device.
    pub app: Option<PathBuf>,
}

impl Programs {
    /// Changes with every update of Sepulkit. This only looks at the size and the time of the files,
    /// because the host does it at each start.
    pub fn fingerprint(&self) -> io::Result<String> {
        let mut fingerprint = String::new();
        for program in [&self.engine, &self.builder] {
            let about = fs::metadata(program)?;
            let modified = about.modified()?.duration_since(SystemTime::UNIX_EPOCH);
            let modified = modified.unwrap_or_default().as_millis();
            let _ = write!(fingerprint, "{:x}-{modified:x} ", about.len());
        }
        fingerprint.truncate(fingerprint.trim_end().len());
        Ok(fingerprint)
    }
}

/// What [`Extensions`] are made of.
pub struct Parts {
    pub store: Store,
    /// For files, such as the secrets that the user enters.
    pub folder: PathBuf,
    pub programs: Programs,
    pub access: Access,
    pub host: Arc<dyn Host>,
    pub runtime: Handle,
    /// How long the process of an extension stays around when nobody needs it.
    pub linger: Duration,
    /// All of them start switched off. If somebody switches one on, that counts.
    pub are_off: bool,
}

impl Parts {
    pub const LINGER: Duration = Duration::from_secs(60);
}

/// What extensions want from the host. None of this may take long.
pub trait Host: Send + Sync {
    /// The [list](Extensions::list) has changed.
    fn changed(&self);
    /// What the user sees of a panel has changed. Something is locked in the meantime, so this can't
    /// call back.
    fn panel(&self, key: &PanelKey, state: &PanelState);
    /// The user has done something in an extension that sends a prompt. The prompts keep the order of
    /// these calls. The result is there once the prompt can't get lost any more. The error says what
    /// has become of it. `by` is the right of the device where the user has done that, see
    /// [`Extensions::for_device`].
    fn prompt(
        &self,
        session: SessionId,
        extension: &str,
        text: String,
        by: Option<GrantId>,
    ) -> BoxFuture<'static, Result<(), String>>;
    /// An agent has something for the user to look at. It's up to the client what comes of it.
    fn suggest(&self, session: SessionId, suggestion: Suggestion);
    /// The title of a session, if it has one.
    fn title(&self, session: SessionId) -> Option<String>;
    /// The folder of the project that a session belongs to. All sessions of a project have the same
    /// one here, wherever they work. This may ask the disk.
    fn project(&self, session: SessionId) -> Option<PathBuf>;
    /// What agents have cost since then, the newest first. This asks the disk.
    fn costs(&self, since: Timestamp) -> Result<Vec<Cost>, String>;
    /// Something has come or gone that extensions [keep running](Extensions::running) for this session.
    fn running_changed(&self, session: SessionId);
}

/// A program that an extension keeps running for a session, until it has really ended.
#[derive(Clone)]
pub struct Running {
    pub id: ExecutionId,
    pub session: SessionId,
    pub extension: Arc<str>,
    pub since: Timestamp,
    pub(crate) command: wishes::Command,
    pub(crate) folder: PathBuf,
    pub(crate) program: Arc<Kept>,
    pub(crate) hidden: Hidden,
}

impl Running {
    /// How it was started.
    pub fn line(&self) -> String {
        self.command.line()
    }
    /// The end of what it has written.
    pub fn recent(&self) -> String {
        self.hidden.hide_in(self.program.recent())
    }

    /// It ends in a moment, with everything that it has started. The extension hears that when it uses it
    /// the next time.
    pub fn stop(&self) {
        self.program.stop();
    }

    pub(crate) async fn wait_for_end(&self) {
        while self.program.end().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// What a prompt has cost, as extensions get it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cost {
    /// When the agent began, in milliseconds since 1970.
    pub time: u64,
    pub model: String,
    /// In AI credits, and a dollar counts as a hundred of them.
    pub credits: f64,
    /// Nobody has said what a part of that really was.
    pub is_estimate: bool,
    /// What it has cost after that to keep the conversation in the model's cache.
    pub cache_credits: f64,
    /// So much of both was paid in dollars.
    pub dollars: f64,
    /// Its folder.
    pub project: String,
    pub session: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suggestion {
    Theme { extension: String, theme: String },
    Panel { extension: String, panel: String },
}

/// A session, as far as extensions have to know it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub session: SessionId,
    pub folder: PathBuf,
    pub trusted: bool,
    /// It's on another computer, and nobody goes there before the user works in this session.
    pub is_far: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PanelKey {
    pub session: SessionId,
    pub extension: String,
    pub panel: String,
}

/// Everything about extensions in a host. Cheap to clone.
#[derive(Clone)]
pub struct Extensions(pub(crate) Arc<Inner>, User);

/// Whoever clicks and runs commands.
#[derive(Clone, Default)]
struct User {
    /// `None` if they're at this computer.
    by: Option<GrantId>,
    /// Fires when they may not do this any more.
    cancel: CancellationToken,
}

pub struct Inner {
    pub store: Store,
    pub programs: Programs,
    pub outside: Outside,
    pub host: Arc<dyn Host>,
    pub runtime: Handle,
    pub folder: PathBuf,
    pub linger: Duration,
    /// Never locked for long.
    state: Mutex<State>,
    /// One change of what counts at a time.
    changing: tokio::sync::Mutex<()>,
    /// What was checked and may be published soon.
    pub prepared: Mutex<VecDeque<Arc<Prepared>>>,
    /// The last source that can't be published, until somebody has heard why.
    pub unfit: Mutex<Option<(String, Unfit)>>,
    /// Whether some agent has been told something about extensions, also about earlier ones.
    pub is_known: AtomicBool,
    running: Mutex<BTreeMap<ExecutionId, Running>>,
    /// See [`Parts::are_off`].
    are_off: bool,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    panels: Panels,
}

type Panels = HashMap<PanelKey, Watched>;

struct Entry {
    version: Arc<Version>,
    newest: u32,
    created: Timestamp,
    /// Why it's off. Empty if the user wants it that way.
    off: Option<String>,
    setback: Option<Setback>,
    growth: Option<Growth>,
    author: Author,
    /// See [`Programs::fingerprint`].
    checked: String,
    runner: Option<Runner>,
    /// Fires once the runner before this one knows that it was replaced.
    last: Option<oneshot::Receiver<()>>,
    /// The times of the last ones.
    failures: VecDeque<Instant>,
    log: VecDeque<String>,
}

/// A version is fine, but one of its panels can't be drawn at the moment.
#[derive(Clone)]
pub struct Growth {
    pub version: u32,
    pub panel: String,
    pub why: String,
}

/// A panel that somebody sees.
struct Watched {
    place: Place,
    /// The rows that each client wants to see.
    clients: BTreeMap<u64, Rows>,
    state: PanelState,
}

pub fn now() -> Timestamp {
    SystemTime::now().into()
}

/// How something is done for someone.
#[derive(Clone, Default)]
pub struct Manner {
    /// The user has approved the call. So it may change something, even if the folder isn't trusted.
    pub is_approved: bool,
    /// The user was asked in the words of the extension. So it may also do what can't be undone.
    pub is_confirmed: bool,
    /// The same for a click or a command, where the version that does it compares it with its own
    /// question.
    pub confirmed: Option<Confirmation>,
    /// The version that this is about. No other one may do it.
    pub version: Option<u32>,
    /// For the prompts that come of it, see [`Host::prompt`].
    pub by: Option<GrantId>,
    pub cancel: CancellationToken,
    pub progress: Option<Progress>,
}

impl Extensions {
    /// The same for a user at another device, who has this right. When `revoked` fires, whatever
    /// they've set going in here ends.
    pub fn for_device(&self, grant: GrantId, revoked: CancellationToken) -> Self {
        let user = User {
            by: Some(grant),
            cancel: revoked,
        };
        Self(self.0.clone(), user)
    }

    /// How something is done that the user wants.
    fn manner(&self, confirmed: Option<Confirmation>) -> Manner {
        Manner {
            confirmed,
            by: self.1.by,
            cancel: self.1.cancel.clone(),
            ..Manner::default()
        }
    }

    /// This only reads the list, so no extension can keep the host from starting.
    pub fn new(parts: Parts) -> Self {
        let Parts {
            store,
            folder,
            programs,
            access,
            host,
            runtime,
            linger,
            are_off,
        } = parts;
        let installed = store.all().unwrap_or_else(|error| {
            tracing::error!(%error, "the list of extensions can't be read");
            Vec::new()
        });
        // Better ask in vain than let an agent go on with tools that are gone.
        let is_known = store.is_known().unwrap_or(true);
        let entries = installed
            .into_iter()
            .map(|installed| {
                let mut entry = Entry::new(installed, Arc::default());
                if are_off {
                    entry.off.get_or_insert_default();
                }
                (entry.version.name.to_string(), entry)
            })
            .collect();
        let secrets = Arc::new(Secrets::new(&folder));
        let inner = Inner {
            store,
            programs,
            outside: Outside {
                access,
                client: fetch::client(),
                secrets,
                folders: folder.join("extension-folders"),
            },
            host,
            runtime,
            folder,
            linger,
            state: Mutex::new(State {
                entries,
                panels: HashMap::new(),
            }),
            changing: tokio::sync::Mutex::default(),
            prepared: Mutex::default(),
            unfit: Mutex::default(),
            is_known: is_known.into(),
            running: Mutex::default(),
            are_off,
        };
        Self(Arc::new(inner), User::default())
    }

    /// Checks everything that's on once more if this is another Sepulkit than the last time. Whatever
    /// doesn't work any more goes back to a version that does, or is off. What only didn't work with
    /// another one counts again. That takes a while, and the host doesn't have to wait for it.
    pub async fn check_again(&self) {
        if self.0.are_off || !self.are_there() {
            return;
        }
        let fingerprint = match self.0.programs.fingerprint() {
            Ok(fingerprint) => fingerprint,
            Err(error) => {
                tracing::error!(%error, "the programs for extensions are missing");
                return;
            }
        };
        self.0.try_broken_again(&fingerprint).await;
        for name in self.0.names() {
            // Going back leads to another version that may have the same problem.
            while self.0.check_one_again(&name, &fingerprint).await {}
        }
    }

    /// Whether there are any, on or off.
    fn are_there(&self) -> bool {
        !self.0.state().entries.is_empty()
    }

    /// Whether an agent may have to hear something: from a hook, or that tools have come or gone.
    /// This is quick.
    pub fn may_have_news(&self) -> bool {
        self.are_there() || self.0.is_known.load(Ordering::Relaxed)
    }

    /// By name.
    pub fn list(&self) -> Vec<Listed> {
        self.0.list()
    }

    /// The newest one first.
    pub async fn versions(&self, name: &str) -> Result<Vec<ListedVersion>, String> {
        let versions = self.0.versions(name).await?;
        let manifests = versions.iter().map(|it| read_manifest(&it.manifest));
        let manifests: Vec<Manifest> = manifests.collect();
        let before = |number: Option<u32>| {
            let at = versions.iter().position(|it| Some(it.number) == number)?;
            Some(&manifests[at])
        };
        let listed = versions
            .iter()
            .zip(&manifests)
            .map(|(version, manifest)| ListedVersion {
                number: version.number,
                created: version.created.0,
                author: read(&version.author),
                follows: version.follows.filter(|it| before(Some(*it)).is_some()),
                change: version.change.clone(),
                changes: describe_changes(before(version.follows), manifest),
                broken: version.broken.as_deref().map(|it| read::<Setback>(it).why),
            });
        Ok(listed.collect())
    }

    /// The TypeScript of a version, or of the one that counts.
    pub async fn source(&self, name: &str, version: Option<u32>) -> Result<String, String> {
        let version = match version {
            Some(version) => version,
            None => self.0.current(name)?.number,
        };
        self.0.source(name, version).await
    }

    /// The last lines that an extension has written into its log.
    pub fn log(&self, name: &str) -> Vec<String> {
        let state = self.0.state();
        let entry = state.entries.get(name);
        entry.map_or_else(Vec::new, |entry| entry.log.iter().cloned().collect())
    }

    /// Goes to another version, or to the one that this one has replaced. The states stay. `seen` is
    /// the version that counted when somebody decided that. If it's another one by now, nothing
    /// changes.
    pub async fn go_to(
        &self,
        name: &str,
        version: Option<u32>,
        seen: Option<u32>,
    ) -> Result<u32, String> {
        self.0.go_to(name, version, seen).await
    }

    pub async fn turn_off(&self, name: &str) -> Result<(), String> {
        self.0.switch(name, None, Some(""), None).await
    }

    pub async fn turn_on(&self, name: &str) -> Result<(), String> {
        self.0.switch(name, None, None, None).await
    }

    /// Deletes an extension with all its versions, states and secrets.
    pub async fn remove(&self, name: &str) -> Result<(), String> {
        self.0.remove(name).await
    }

    /// The user has entered a secret for this server. Without a value, it's forgotten.
    pub async fn set_secret(
        &self,
        name: &str,
        secret: &str,
        server: Option<&str>,
        value: Option<String>,
    ) -> Result<(), String> {
        let version = self.0.current(name)?;
        let mut needs = version.manifest.needs.secrets.iter();
        let need = needs.find(|need| need.name == secret);
        let need = need
            .ok_or_else(|| format!("{name} doesn't need a secret called {secret}."))?
            .clone();
        let now = need.receiver();
        if let Some(server) = server.filter(|server| *server != now) {
            return Err(format!(
                "{name} uses {secret} for {now} by now, and not for {server}. So nothing was saved."
            ));
        }
        let (secrets, owner) = (self.0.outside.secrets.clone(), name.to_owned());
        let saved = self
            .0
            .block(move || secrets.set(&owner, &need, value.as_deref()));
        saved
            .await
            .map_err(|error| format!("The secret couldn't be saved: {error}"))?;
        // They still have the old one.
        self.0.stop_running(|it| *it.extension == *name);
        self.0.host.changed();
        Ok(())
    }

    // --- Programs that keep running

    /// Those of a session, in the order in which they were started.
    pub fn running(&self, session: SessionId) -> Vec<Running> {
        let running = self.0.running();
        let of_session = running.values().filter(|it| it.session == session);
        of_session.cloned().collect()
    }

    /// Ends those of a session, or of all of them. If an extension needs one again, it starts it again.
    pub fn stop_running(&self, session: Option<SessionId>) {
        self.0
            .stop_running(|it| session.is_none_or(|session| it.session == session));
    }

    /// The session has been deleted. Blocks for some milliseconds.
    pub fn forget_session(&self, session: SessionId) {
        self.0.close_panels(session);
        self.stop_running(Some(session));
        if let Err(error) = self.0.store.forget_session(session) {
            tracing::warn!(%session, %error, "extensions couldn't forget a session");
        }
    }

    // --- What the user does

    /// Shows a panel to a client from now on. `with` gets what there is to see at the moment, and
    /// [`Host::panel`] everything that comes later. Like that one, `with` can't call back.
    pub fn show<T>(
        &self,
        key: PanelKey,
        place: Place,
        client: u64,
        with: impl FnOnce(&PanelState) -> T,
    ) -> Result<T, String> {
        let is_there = {
            let state = self.0.state();
            let entry = state.entries.get(&key.extension);
            entry.is_some_and(|entry| entry.panel(&key.panel).is_some())
        };
        match is_there {
            true => Ok(self.0.show(key, place, client, with)),
            false => Err(format!("There's no panel {}.{}.", key.extension, key.panel)),
        }
    }

    /// The same for a client that comes back with a panel that was there. If it isn't any more, the
    /// client sees that, and also when it's there again.
    pub fn show_again<T>(
        &self,
        key: PanelKey,
        place: Place,
        client: u64,
        with: impl FnOnce(&PanelState) -> T,
    ) -> T {
        self.0.show(key, place, client, with)
    }

    /// The rows of long lists that a client needs. Until it says so, it gets the first ones.
    pub fn show_rows(&self, key: &PanelKey, client: u64, rows: Rows) -> Result<(), String> {
        self.0.show_rows(key, client, rows)
    }

    /// A client doesn't show a panel any more.
    pub fn hide(&self, key: &PanelKey, client: u64) {
        self.0.hide(key, client);
    }

    /// The same for all panels.
    pub fn hide_all(&self, client: u64) {
        let shown: Vec<PanelKey> = {
            let state = self.0.state();
            let panels = state.panels.iter();
            let shown = panels.filter(|(_, watched)| watched.clients.contains_key(&client));
            shown.map(|(key, _)| key.clone()).collect()
        };
        for key in shown {
            self.hide(&key, client);
        }
    }

    /// The session works somewhere else now.
    pub fn moved(&self, to: &Place) {
        self.0.moved(to);
    }

    /// The user trusts other folders now.
    pub fn trust_changed(&self, is_trusted: impl Fn(&Path) -> bool) {
        for watched in self.0.state().panels.values_mut() {
            watched.place.trusted = is_trusted(&watched.place.folder);
        }
    }

    /// Something that the user has done in a panel. If they have to be asked first, the result is
    /// [`Trouble::AskFirst`], unless they have said yes to exactly that. The extension gets all of
    /// these in the order of the calls, no matter who waits for the results.
    pub fn event(
        &self,
        key: &PanelKey,
        event: Event,
        confirmed: Option<Confirmation>,
    ) -> impl Future<Output = Result<(), Trouble>> + Send + use<> {
        let begun = self.begin_event(key, event, confirmed);
        async move { result(begun).await.map(drop) }
    }

    fn begin_event(
        &self,
        key: &PanelKey,
        event: Event,
        confirmed: Option<Confirmation>,
    ) -> Result<Begun, Trouble> {
        if event == Event::Refresh {
            let (answer, result) = oneshot::channel();
            let command = Command::Refresh {
                session: key.session,
                panel: key.panel.clone(),
                answer,
            };
            let version = self.0.send::<Trouble>(&key.extension, |_| Ok(command))?;
            return Ok(Begun { version, result });
        }
        let place = self.0.state().panels.get(key).map(|it| it.place.clone());
        let place = place.ok_or_else(|| Trouble::Sepulkit("This panel isn't open.".into()))?;
        let task = Task::Event {
            panel: key.panel.clone(),
            event,
        };
        let manner = self.manner(confirmed);
        // What the user does in a folder that isn't trusted can still not change anything there.
        let may_change = place.trusted;
        let has_panel = |manifest: &Manifest| manifest.panels.iter().any(|it| it.name == key.panel);
        self.0.begin(
            &key.extension,
            &place,
            task,
            ACTION,
            may_change,
            &manner,
            has_panel,
        )
    }

    /// Runs a command for the user. Returns what they see of it. The same goes for the order as with
    /// [`Extensions::event`].
    pub fn run_command(
        &self,
        extension: &str,
        command: &str,
        text: &str,
        place: &Place,
        confirmed: Option<Confirmation>,
    ) -> impl Future<Output = Result<Option<String>, Trouble>> + Send + use<> {
        let begun = self.begin_command(extension, command, text, place, confirmed);
        async move { Ok(serde_json::from_str(result(begun).await?.get()).unwrap_or_default()) }
    }

    fn begin_command(
        &self,
        extension: &str,
        command: &str,
        text: &str,
        place: &Place,
        confirmed: Option<Confirmation>,
    ) -> Result<Begun, Trouble> {
        let version = self.0.current(extension).map_err(Trouble::Sepulkit)?;
        let mut commands = version.manifest.commands.iter();
        if !commands.any(|spec| spec.name == command) {
            let problem = format!("{extension} has no command {command}.");
            return Err(Trouble::Sepulkit(problem));
        }
        let manner = self.manner(confirmed);
        let task = Task::Command {
            name: command.to_owned(),
            text: text.to_owned(),
        };
        let is_there = |manifest: &Manifest| manifest.commands.iter().any(|it| it.name == command);
        self.0.begin(
            extension,
            place,
            task,
            ACTION,
            place.trusted,
            &manner,
            is_there,
        )
    }

    /// Draws a code block, if an extension can draw this language. The result is a
    /// [`Part`](sepulkit_extension_messages::parts::Part).
    pub async fn render(&self, language: &str, code: &str, place: &Place) -> Option<Box<RawValue>> {
        let language = &language.to_lowercase();
        let has_it = |manifest: &Manifest| manifest.renderers.contains(language);
        let name = {
            let state = self.0.state();
            let mut entries = state.entries.iter();
            let entry = entries.find(|(_, it)| it.is_on() && has_it(&it.version.manifest));
            entry.map(|(name, _)| name.clone())
        }?;
        let task = Task::Render {
            language: language.to_owned(),
            code: code.to_owned(),
        };
        let manner = Manner::default();
        let drawn = self
            .0
            .work(&name, place, task, DRAWING, false, &manner, has_it);
        match drawn.await {
            Ok(tree) if tree.get() == "null" => None,
            Ok(tree) => match Part::read(tree.get()) {
                Ok(_) => Some(tree),
                Err(problem) => {
                    self.0.log(&name, vec![format!("{language}: {problem}")]);
                    None
                }
            },
            Err(trouble) => {
                self.0.log(&name, vec![format!("{language}: {trouble}")]);
                None
            }
        }
    }

    // --- What agents do

    /// Tells all extensions that want to know about something in the loop. Returns what they have to
    /// say, by the name of the extension. If one fails or takes too long, it has nothing to say.
    ///
    /// A single call can have several events. Each extension gets them one after the other. Once one has
    /// taken too long, it doesn't get the rest, because the agent would have to wait again and again.
    pub async fn hook(
        &self,
        hook: HookName,
        events: &[Value],
        place: &Place,
        cancel: &CancellationToken,
    ) -> Vec<(String, Value)> {
        let has_it = |manifest: &Manifest| manifest.hooks.contains(&hook);
        let names: Vec<String> = {
            let state = self.0.state();
            let entries = state.entries.iter();
            let entries = entries.filter(|(_, it)| it.is_on() && has_it(&it.version.manifest));
            entries.map(|(name, _)| name.clone()).collect()
        };
        let manner = Manner {
            cancel: cancel.clone(),
            ..Manner::default()
        };
        let results = names.into_iter().map(async |name| {
            let mut said = Vec::new();
            for event in events {
                let task = Task::Hook {
                    name: hook,
                    event: event.clone(),
                };
                let begun = self
                    .0
                    .begin(&name, place, task, HOOK, place.trusted, &manner, has_it);
                let version = begun.as_ref().ok().map(|begun| begun.version.clone());
                match result(begun).await {
                    Ok(value) => {
                        let value = serde_json::from_str(value.get()).unwrap_or(Value::Null);
                        if !value.is_null() {
                            said.push((name.clone(), value));
                        }
                    }
                    Err(Trouble::Stopped) => break,
                    Err(trouble) => {
                        self.0
                            .log(&name, vec![format!("{} failed: {trouble}", hook.as_str())]);
                        if let (Trouble::TooLong(_), Some(version)) = (trouble, version) {
                            self.0.hangs(&version, hook).await;
                            break;
                        }
                    }
                }
            }
            said
        });
        join_all(results).await.into_iter().flatten().collect()
    }
}

/// Something that was given to an extension.
struct Begun {
    version: Arc<Version>,
    result: oneshot::Receiver<Outcome>,
}

async fn result(begun: Result<Begun, Trouble>) -> Outcome {
    let ended = || {
        Err(Trouble::Sepulkit(
            "Sepulkit ended while this was running.".into(),
        ))
    };
    begun?.result.await.unwrap_or_else(|_| ended())
}

/// Something that we've saved as JSON. If a newer version of Sepulkit has written it in another way,
/// it's as good as empty.
pub fn read<T: DeserializeOwned + Default>(json: &str) -> T {
    serde_json::from_str(json).unwrap_or_default()
}

pub fn read_manifest(json: &str) -> Manifest {
    Manifest::read(serde_json::from_str(json).unwrap_or_default())
}

impl Entry {
    /// `is_removed` is the one of all versions of this extension.
    fn new(installed: Installed, is_removed: Arc<AtomicBool>) -> Self {
        Self {
            version: Arc::new(Version {
                name: installed.name.as_str().into(),
                number: installed.version,
                since: installed.since,
                manifest: Arc::new(read_manifest(&installed.manifest)),
                is_removed,
            }),
            newest: installed.newest,
            created: installed.created,
            off: installed.off,
            setback: installed.trouble.as_deref().map(read),
            growth: None,
            author: read(&installed.author),
            checked: installed.checked,
            runner: None,
            last: None,
            failures: VecDeque::new(),
            log: VecDeque::new(),
        }
    }

    fn is_on(&self) -> bool {
        self.off.is_none()
    }

    /// Why nobody can use it. Only if it's off.
    fn why_off(&self) -> Option<String> {
        let name = &self.version.name;
        Some(match self.off.as_deref()? {
            "" => format!("The extension {name} is off."),
            why => format!("The extension {name} is off. {}", read::<Setback>(why).why),
        })
    }

    fn panel(&self, name: &str) -> Option<&PanelSpec> {
        let mut panels = self.version.manifest.panels.iter();
        panels.find(|panel| panel.name == name)
    }

    fn is_on_trial(&self) -> bool {
        now().since(self.created) < TRIAL
    }

    /// Whoever counts next takes over. This one ends what it has begun. Returns what the next one has to wait for.
    fn retire(&mut self) -> Option<oneshot::Receiver<()>> {
        let Some(runner) = self.runner.take() else {
            return self.last.take();
        };
        let (done, is_done) = oneshot::channel();
        runner.send(Command::Retire(done));
        Some(is_done)
    }
}

impl Watched {
    /// What all clients together want to see.
    fn rows(&self) -> Rows {
        let mut rows = Rows::new();
        let lists = self.clients.values().flat_map(|rows| rows.keys());
        for list in lists {
            let mut wanted = Vec::new();
            for client in self.clients.values() {
                match client.get(list) {
                    Some(rows) => wanted.extend(rows),
                    None => wanted.extend(0..FIRST_ROWS),
                }
            }
            wanted.sort_unstable();
            wanted.dedup();
            wanted.truncate(MOST_ROWS);
            rows.insert(list.clone(), wanted);
        }
        rows
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn running(&self) -> MutexGuard<'_, BTreeMap<ExecutionId, Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows the user that this runs, until it [has ended](Self::has_ended).
    pub fn list_running(&self, running: Running) {
        let (id, session, program) = (running.id, running.session, running.program.clone());
        self.running().insert(id, running);
        self.host.running_changed(session);
        // Nobody could take it out again before it was there.
        if program.end().is_some() {
            self.has_ended(id);
        }
    }

    pub fn has_ended(&self, id: ExecutionId) {
        let gone = self.running().remove(&id);
        if let Some(gone) = gone {
            self.host.running_changed(gone.session);
        }
    }

    /// The same program for the same session, if it was told to end and hasn't yet.
    pub fn ending(
        &self,
        asking: &Asking,
        command: &wishes::Command,
        folder: &Path,
    ) -> Option<Running> {
        let running = self.running();
        let is_it = |it: &&Running| {
            (&it.extension, it.session) == (&asking.extension, asking.session)
                && (&it.command, &*it.folder) == (command, folder)
                && !it.program.is_going()
        };
        running.values().find(is_it).cloned()
    }

    fn stop_running(&self, is_it: impl Fn(&Running) -> bool) {
        let running = self.running();
        running
            .values()
            .filter(|it| is_it(it))
            .for_each(Running::stop);
    }

    /// Runs something that waits for the disk or for a program.
    pub async fn block<T: Send + 'static>(&self, act: impl FnOnce() -> T + Send + 'static) -> T {
        match self.runtime.spawn_blocking(act).await {
            Ok(done) => done,
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                // The host ends, and nobody waits for anything any more.
                Err(_) => std::future::pending().await,
            },
        }
    }

    pub fn start_engine(&self) -> Result<Process, String> {
        start(&self.programs.engine, MEMORY)
    }

    // --- What there is

    fn list(&self) -> Vec<Listed> {
        let state = self.state();
        let listed = state.entries.iter().map(|(name, entry)| {
            let secrets = &entry.version.manifest.needs.secrets;
            Listed {
                manifest: Manifest::clone(&entry.version.manifest),
                version: entry.version.number,
                newest: entry.newest,
                status: match entry.off.as_deref() {
                    None => ListedStatus::On,
                    Some("") => ListedStatus::Off,
                    Some(_) => ListedStatus::Broken,
                },
                created: entry.created.0,
                author: entry.author.clone(),
                setback: entry.setback.clone(),
                missing_secrets: self.outside.secrets.missing(name, secrets),
            }
        });
        listed.collect()
    }

    /// The version that counts, whether it's on or not.
    pub fn current(&self, name: &str) -> Result<Arc<Version>, String> {
        let state = self.state();
        match state.entries.get(name) {
            Some(entry) => Ok(entry.version.clone()),
            None => {
                let names: Vec<_> = state.entries.keys().map(String::as_str).collect();
                Err(match names.is_empty() {
                    true => format!("There's no extension called {name}. There are none yet."),
                    false => format!(
                        "There's no extension called {name}. There is: {}.",
                        names.join(", ")
                    ),
                })
            }
        }
    }

    /// All that are on, with their versions.
    pub fn live(&self) -> Vec<Arc<Version>> {
        let state = self.state();
        let entries = state.entries.values().filter(|entry| entry.is_on());
        entries.map(|entry| entry.version.clone()).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.state().entries.keys().cloned().collect()
    }

    pub fn setback(&self, name: &str) -> Option<Setback> {
        self.state().entries.get(name)?.setback.clone()
    }

    /// One of its panels has more in it now than can be drawn.
    pub fn has_grown(&self, version: &Version, panel: &str, why: &str) {
        let mut state = self.state();
        if let Some(entry) = state.entries.get_mut(&*version.name) {
            entry.growth = Some(Growth {
                version: version.number,
                panel: panel.to_owned(),
                why: why.to_owned(),
            });
        }
    }

    pub fn growth(&self, version: &Version) -> Option<Growth> {
        let state = self.state();
        let growth = state.entries.get(&*version.name)?.growth.clone();
        growth.filter(|growth| growth.version == version.number)
    }

    /// The newest version, whether or not it counts, and why the extension is off.
    pub fn newest(&self, name: &str) -> Option<(u32, Option<String>)> {
        let state = self.state();
        let entry = state.entries.get(name)?;
        Some((entry.newest, entry.off.clone()))
    }

    pub async fn versions(self: &Arc<Self>, name: &str) -> Result<Vec<VersionInfo>, String> {
        self.current(name)?;
        let (inner, name) = (self.clone(), name.to_owned());
        let versions = self.block(move || inner.store.versions(&name)).await;
        versions.map_err(|error| error.to_string())
    }

    pub async fn source(self: &Arc<Self>, name: &str, version: u32) -> Result<String, String> {
        let (inner, wanted) = (self.clone(), name.to_owned());
        let code = self.block(move || inner.store.code(&wanted, version)).await;
        let code = code.map_err(|error| error.to_string())?;
        code.map(|code| code.source)
            .ok_or_else(|| format!("{name} has no version {version}."))
    }

    /// What agents have cost, for an extension with these privileges.
    pub async fn costs(&self, days: f64, needs: &Needs) -> Answer {
        if needs.costs.is_none() {
            return Answer::Failed("`costs` is a privilege. Add `costs` to `needs`.".into());
        }
        let ago = days.clamp(0.0, MOST_DAYS) * 86_400_000.0;
        let since = Timestamp(now().0.saturating_sub(ago as u64));
        let host = self.host.clone();
        match self.block(move || host.costs(since)).await {
            Ok(costs) => Answer::Done(json!(costs)),
            Err(problem) => {
                be_silent_if_ending();
                Answer::Failed(problem)
            }
        }
    }

    pub fn log(&self, name: &str, lines: Vec<String>) {
        let mut state = self.state();
        if let Some(entry) = state.entries.get_mut(name) {
            entry.log.extend(lines);
            let extra = entry.log.len().saturating_sub(LOG);
            entry.log.drain(..extra);
        }
    }

    // --- Work

    /// Gives the version that counts something to do and waits for the result. `is_there` says
    /// whether it can do that at all.
    #[expect(
        clippy::too_many_arguments,
        reason = "each says something else about the work"
    )]
    pub async fn work(
        self: &Arc<Self>,
        name: &str,
        place: &Place,
        task: Task,
        limit: Duration,
        may_change: bool,
        manner: &Manner,
        is_there: impl Fn(&Manifest) -> bool,
    ) -> Outcome {
        let begun = self.begin(name, place, task, limit, may_change, manner, is_there);
        result(begun).await
    }

    /// The same without waiting.
    #[expect(
        clippy::too_many_arguments,
        reason = "each says something else about the work"
    )]
    fn begin(
        self: &Arc<Self>,
        name: &str,
        place: &Place,
        task: Task,
        limit: Duration,
        may_change: bool,
        manner: &Manner,
        is_there: impl Fn(&Manifest) -> bool,
    ) -> Result<Begun, Trouble> {
        let (answer, result) = oneshot::channel();
        // It changes nothing. The user is only asked because of what it finds out.
        let only_asks = matches!(task, Task::Confirm { .. });
        let sent = self.send(name, |version| {
            let number = version.number;
            if manner.version.is_some_and(|wanted| wanted != number) {
                return Err(Trouble::Replaced(format!(
                    "{name} has just changed to version {number}, so this didn't run. Try it again."
                )));
            }
            if !is_there(&version.manifest) {
                return Err(Trouble::Sepulkit(format!(
                    "{name} doesn't have that any more (version {number})."
                )));
            }
            Ok(Command::Start(Box::new(Start {
                session: place.session,
                task,
                asking: Asking {
                    only_asks,
                    is_confirmed: manner.is_confirmed,
                    ..asking(version, place, may_change)
                },
                confirmed: manner.confirmed.clone(),
                limit,
                by: manner.by,
                cancel: manner.cancel.clone(),
                progress: manner.progress.clone(),
                answers: vec![answer],
            })))
        });
        Ok(Begun {
            version: sent?,
            result,
        })
    }

    /// Calls a tool. The result is an [`Outcome`](sepulkit_extension_messages::Outcome).
    pub async fn call(
        self: &Arc<Self>,
        name: &str,
        tool: &str,
        input: Value,
        place: &Place,
        manner: &Manner,
    ) -> Outcome {
        let task = Task::Tool {
            name: tool.to_owned(),
            input,
        };
        let may_change = place.trusted || manner.is_approved;
        let is_there = |manifest: &Manifest| manifest.tools.iter().any(|it| it.name == tool);
        self.work(name, place, task, TOOL, may_change, manner, is_there)
            .await
    }

    /// What the user should be asked before a call of this version.
    pub async fn question(
        self: &Arc<Self>,
        version: &Version,
        tool: &str,
        input: Value,
        place: &Place,
    ) -> Result<Option<String>, Trouble> {
        let task = Task::Confirm {
            name: tool.to_owned(),
            input,
        };
        let is_there = |manifest: &Manifest| manifest.tools.iter().any(|it| it.name == tool);
        let manner = Manner {
            version: Some(version.number),
            ..Manner::default()
        };
        let name = &version.name;
        let asked = self.work(name, place, task, QUESTION, false, &manner, is_there);
        Ok(read(asked.await?.get()))
    }

    /// Sends something to the version that counts, and starts it if necessary. Returns which one that
    /// is.
    fn send<E: From<String>>(
        self: &Arc<Self>,
        name: &str,
        make: impl FnOnce(&Arc<Version>) -> Result<Command, E>,
    ) -> Result<Arc<Version>, E> {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let Some(entry) = entries.get_mut(name) else {
            return Err(format!("There's no extension called {name}.").into());
        };
        if let Some(why) = entry.why_off() {
            return Err(why.into());
        }
        let command = make(&entry.version)?;
        self.runner(entry, panels).send(command);
        Ok(entry.version.clone())
    }

    /// The process of the version that counts. A new one first hears about all panels that somebody
    /// sees. The next thing that comes may be a click, and without the panel, that would do nothing.
    fn runner<'a>(self: &Arc<Self>, entry: &'a mut Entry, panels: &Panels) -> &'a Runner {
        let (version, last) = (&entry.version, &mut entry.last);
        entry.runner.get_or_insert_with(|| {
            let runner = Runner::start(self, version.clone(), last.take());
            for (key, watched) in panels.iter().filter(|(key, _)| version.has_panel(key)) {
                runner.send(show_command(key, watched, version));
            }
            runner
        })
    }

    /// Lets the version that counts draw some of its panels.
    fn draw<'a>(
        self: &Arc<Self>,
        entry: &mut Entry,
        panels: &Panels,
        keys: impl IntoIterator<Item = &'a PanelKey>,
    ) {
        let Some(runner) = &entry.runner else {
            // It starts with all of them.
            self.runner(entry, panels);
            return;
        };
        for key in keys {
            if let Some(watched) = panels.get(key) {
                runner.send(show_command(key, watched, &entry.version));
            }
        }
    }

    /// Whether a runner that has nothing to do may end. From then on, nobody can send it anything,
    /// and there may already be another one for the same version.
    pub fn let_go(
        &self,
        runner: RunnerId,
        version: &Version,
        inbox: &tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> bool {
        let mut state = self.state();
        if !inbox.is_empty() {
            return false;
        }
        if let Some(entry) = state.entries.get_mut(&*version.name) {
            entry.forget_runner(runner);
        }
        true
    }

    /// Whether somebody else runs the extension by now.
    pub fn is_replaced(&self, version: &Arc<Version>) -> bool {
        let state = self.state();
        let entry = state.entries.get(&*version.name);
        entry.is_some_and(|entry| entry.is_on() && !Arc::ptr_eq(&entry.version, version))
    }

    /// Gives the version that counts what an earlier one has changed at the end of its last work.
    /// Returns once that's saved, because an agent may hear about it right after this. If that one
    /// has changed the same thing, the result says so, and nothing is saved. `None` if nobody could
    /// take it.
    pub async fn merge(
        self: &Arc<Self>,
        from: &Version,
        late: Vec<LateState>,
        care: Care,
    ) -> Option<Result<(), String>> {
        let (done, is_done) = oneshot::channel();
        let sent = self.send(&from.name, |version| {
            if std::ptr::eq(&raw const **version, from) {
                return Err("It's the same one.".to_owned());
            }
            if !Arc::ptr_eq(&version.is_removed, &from.is_removed) {
                return Err("It's another extension with the same name.".to_owned());
            }
            Ok(Command::Merge {
                late,
                is_foreign: from.number < version.number,
                care,
                done,
            })
        });
        let version = sent.ok()?;
        let done = is_done.await.ok()?;
        Some(done.map_err(|what| {
            format!(
                "The last thing that this has changed wasn't saved. {} was started anew in the \
                 meantime, with version {}, and that one has changed `{what}`, too. Look at what's \
                 there now before you try it again.",
                version.name, version.number
            )
        }))
    }

    // --- Failures

    pub fn is_on_trial(&self, version: &Version) -> bool {
        let state = self.state();
        let entry = state.entries.get(&*version.name);
        entry.is_some_and(|entry| entry.version.number == version.number && entry.is_on_trial())
    }

    /// Counts a failure. Returns whether it's time to go back.
    pub fn has_failed_enough(&self, version: &Version) -> bool {
        let mut state = self.state();
        let entry = state.entries.get_mut(&*version.name);
        let Some(entry) = entry.filter(|entry| entry.version.number == version.number) else {
            return false;
        };
        let now = Instant::now();
        entry.failures.push_back(now);
        entry.failures.retain(|at| now.duration_since(*at) < TRIAL);
        entry.is_on_trial() || entry.failures.len() >= MOST_FAILURES
    }

    /// A hook doesn't come to an end. The agent had to wait for it, so that's like a crash.
    async fn hangs(self: &Arc<Self>, version: &Version, hook: HookName) {
        if self.has_failed_enough(version) {
            let why = format!(
                "The hook `{}` took longer than {} s, and the agent had to wait for it.",
                hook.as_str(),
                HOOK.as_secs()
            );
            self.take_back(version, &why).await;
        }
    }

    /// A runner has ended. Decides what comes next, and answers everyone who still waits for it.
    pub async fn runner_ended(
        self: &Arc<Self>,
        runner: RunnerId,
        version: Arc<Version>,
        end: End,
        mut rest: Rest,
    ) {
        let counted = {
            let mut state = self.state();
            let entry = state.entries.get_mut(&*version.name);
            entry.is_some_and(|entry| entry.forget_runner(runner))
        };
        let (text, shows_again) = match end {
            End::Idle => ("It was no longer running.".to_owned(), false),
            End::Sepulkit(problem) => {
                tracing::warn!(name = &*version.name, problem, "an extension can't run");
                (problem, false)
            }
            End::Failed(failure) => {
                let why = describe(&failure);
                let has_failed_enough = match failure.kind {
                    // That was the last one, see `Runner`.
                    FailureKind::BadPanel => counted,
                    FailureKind::Stalled => false,
                    _ => counted && self.has_failed_enough(&version),
                };
                tracing::info!(
                    name = &*version.name,
                    version = version.number,
                    why,
                    "failed"
                );
                self.log(&version.name, vec![why.clone()]);
                let done = match has_failed_enough {
                    true => self.take_back(&version, &why).await,
                    false => "It starts again when it's needed, with its last state.".to_owned(),
                };
                let name = &version.name;
                (
                    format!("The extension {name} has failed: {why}\n{done}"),
                    true,
                )
            }
        };
        // By now, nobody can send it anything.
        while let Ok(command) = rest.inbox.try_recv() {
            match command {
                Command::Start(start) => rest.works.extend(start.answers),
                Command::Refresh { answer, .. } => rest.works.push(answer),
                _ => {}
            }
        }
        for answer in rest.works {
            let _ = answer.send(Err(Trouble::Failed(text.clone())));
        }
        if counted && shows_again {
            self.show_all(&version.name);
        } else if counted {
            self.show_problem(&version.name, &text);
        }
    }

    /// Returns whether another version counts now.
    async fn check_one_again(self: &Arc<Self>, name: &str, fingerprint: &str) -> bool {
        let version = {
            let state = self.state();
            let entry = state.entries.get(name);
            let entry = entry.filter(|entry| entry.is_on() && entry.checked != fingerprint);
            entry.map(|entry| entry.version.clone())
        };
        let Some(version) = version else {
            return false;
        };
        let number = version.number;
        let why = match self.fits(name, number).await {
            Some(Ok(())) => {
                let (inner, name) = (self.clone(), name.to_owned());
                let checked = fingerprint.to_owned();
                let saved = self.block(move || inner.store.set_checked(&name, number, &checked));
                if let Err(error) = saved.await {
                    tracing::warn!(%error, "couldn't note that an extension still works");
                }
                return false;
            }
            Some(Err(why)) => why,
            None => return false,
        };
        tracing::warn!(name, number, why, "an extension is broken since an update");
        // It has worked for a while, so nothing that it has done is wrong.
        self.go_back(&version, &why, false).await;
        self.current(name).is_ok_and(|now| now.number != number)
    }

    /// Whether a version works with this Sepulkit, or why not. `None` if nobody can tell at the moment.
    async fn fits(self: &Arc<Self>, name: &str, number: u32) -> Option<Result<(), String>> {
        let source = self.source(name, number).await.ok()?;
        let unfit = match self.prepare(&source, &format!("{name}.ts")).await {
            Ok(_) => return Some(Ok(())),
            Err(unfit) if unfit.is_only_in_tests => return Some(Ok(())),
            Err(unfit) => unfit,
        };
        let problems = unfit.problems.join("\n");
        if !unfit.is_wrong {
            tracing::warn!(name, problems, "couldn't check an extension again");
            return None;
        }
        Some(Err(format!("{NOT_WITH_THIS}{problems}")))
    }

    /// Tries everything again that only didn't work with another Sepulkit. Somebody may have gone back to
    /// an older one for a while, and that didn't know yet what these versions need.
    async fn try_broken_again(self: &Arc<Self>, fingerprint: &str) {
        let inner = self.clone();
        let broken = match self.block(move || inner.store.broken()).await {
            Ok(broken) => broken,
            Err(error) => {
                tracing::error!(%error, "can't read which extensions are broken");
                return;
            }
        };
        let mut mended: BTreeMap<String, Vec<Setback>> = BTreeMap::new();
        for (name, number, setback) in broken {
            let setback = read::<Setback>(&setback);
            if !is_about_another(&setback, fingerprint) {
                continue;
            }
            let Some(fits) = self.fits(&name, number).await else {
                continue;
            };
            let why = fits.err().map(|why| Setback {
                why,
                with: Some(fingerprint.to_owned()),
                ..setback.clone()
            });
            let (inner, of, checked) = (self.clone(), name.clone(), fingerprint.to_owned());
            let works = why.is_none();
            let saved = self.block(move || match why {
                Some(why) => inner.store.set_broken(&of, number, &json(&why)),
                None => inner.store.mend(&of, number, &checked),
            });
            match saved.await {
                Ok(()) if works => mended.entry(name).or_default().push(setback),
                Ok(()) => {}
                Err(error) => tracing::warn!(name, %error, "couldn't note how a broken version is"),
            }
        }
        for (name, mended) in mended {
            self.bring_back(&name, &mended).await;
        }
    }

    /// Goes on with what counted before another Sepulkit went back, unless somebody has decided
    /// something since then.
    async fn bring_back(self: &Arc<Self>, name: &str, mended: &[Setback]) {
        let _changing = self.changing.lock().await;
        let Some(last) = self.setback(name) else {
            return;
        };
        let Some(mut version) = mended.iter().find(|it| it.version == last.version) else {
            return;
        };
        // It went back from one to the next until one worked. Each of them is older than the one before.
        loop {
            let before = mended.iter().filter(|it| it.now == Some(version.version));
            match before.max_by_key(|it| it.at) {
                Some(before) => version = before,
                None => break,
            }
        }
        let number = version.version;
        let (inner, wanted) = (self.clone(), name.to_owned());
        let switched = self.block(move || inner.store.switch(&wanted, number, None, now()));
        match switched.await {
            Ok(()) => {
                tracing::info!(name, number, "works with this Sepulkit, so it counts again");
                self.reload(name).await;
            }
            Err(error) => tracing::error!(name, %error, "couldn't go on with a version"),
        }
    }

    /// Goes from a version that doesn't work to the last one that did. Returns what has happened, in
    /// words for whoever has used it.
    async fn take_back(self: &Arc<Self>, version: &Version, why: &str) -> String {
        let undo = self.is_on_trial(version);
        self.go_back(version, why, undo).await
    }

    async fn go_back(self: &Arc<Self>, version: &Version, why: &str, undo: bool) -> String {
        let _changing = self.changing.lock().await;
        let (name, broken) = (version.name.to_string(), version.number);
        let taken = {
            let (inner, name, why) = (self.clone(), name.clone(), why.to_owned());
            self.block(move || inner.take_back_on_disk(&name, broken, undo, why))
                .await
        };
        match taken {
            Ok(Some(setback)) => {
                self.reload(&name).await;
                let done = match setback.now {
                    Some(now) => format!("Sepulkit went back to version {now} of it."),
                    None => "It has no other version that works, so it's off now.".into(),
                };
                match setback.lost {
                    Some(file) => format!(
                        "{done} Its state is the one from before version {broken}, too. What had \
                         changed since then is in {file}"
                    ),
                    None => done,
                }
            }
            Ok(None) => "Another version has taken over in the meantime.".into(),
            Err(problem) => {
                tracing::error!(name, problem, "couldn't go back to another version");
                format!("Sepulkit couldn't go back to another version: {problem}")
            }
        }
    }

    fn take_back_on_disk(
        &self,
        name: &str,
        broken: u32,
        undo: bool,
        why: String,
    ) -> Result<Option<Setback>, String> {
        let words = |error: sepulkit_store::StoreError| error.to_string();
        let versions = self.store.versions(name).map_err(words)?;
        let version = versions.iter().find(|it| it.number == broken);
        let this = self.programs.fingerprint().ok();
        let mut setback = Setback {
            version: broken,
            why,
            now: last_good_before(&versions, broken),
            at: now().0,
            lost: None,
            with: this.filter(|this| version.is_some_and(|it| it.checked != *this)),
        };
        let lost = self
            .store
            .take_back(name, broken, setback.now, undo, &json(&setback), now())
            .map_err(words)?;
        let Some(lost) = lost else {
            return Ok(None);
        };
        if !lost.is_empty() {
            match self.keep_lost(name, broken, &lost) {
                Ok(file) => {
                    setback.lost = Some(file.to_string_lossy().into_owned());
                    let noted = self.store.set_trouble(name, &json(&setback));
                    noted.map_err(words)?;
                }
                Err(error) => tracing::warn!(name, %error, "couldn't keep a lost state"),
            }
        }
        Ok(Some(setback))
    }

    /// Writes down what somebody has changed with a version that didn't work.
    fn keep_lost(&self, name: &str, version: u32, lost: &[SavedState]) -> io::Result<PathBuf> {
        let states = lost.iter().map(|state| {
            let owner = match state.owner.as_str() {
                "" => "all sessions",
                owner => owner,
            };
            (owner.to_owned(), read::<Value>(&state.json))
        });
        let states: serde_json::Map<String, Value> = states.collect();
        let folder = self.folder.join("extension-states");
        fs::create_dir_all(&folder)?;
        let file = folder.join(format!("{name}-{version}.json"));
        fs::write(&file, serde_json::to_string_pretty(&states)?)?;
        Ok(file)
    }

    // --- Changes

    async fn go_to(
        self: &Arc<Self>,
        name: &str,
        version: Option<u32>,
        seen: Option<u32>,
    ) -> Result<u32, String> {
        let versions = self.versions(name).await?;
        let current = self.current(name)?.number;
        still_counts(name, current, seen)?;
        let find = |number| versions.iter().find(|it| it.number == number);
        let wanted = match version {
            Some(version) => version,
            None => last_good_before(&versions, current)
                .ok_or_else(|| format!("Version {current} is the first one that works."))?,
        };
        let version = find(wanted).ok_or_else(|| format!("{name} has no version {wanted}."))?;
        if let Some(why) = &version.broken {
            let why = quoted(&read::<Setback>(why).why);
            return Err(format!("Version {wanted} doesn't work: {why}"));
        }
        self.switch(name, Some(wanted), None, Some(current)).await?;
        Ok(wanted)
    }

    /// Without a version, it's the one that counts.
    async fn switch(
        self: &Arc<Self>,
        name: &str,
        version: Option<u32>,
        off: Option<&'static str>,
        seen: Option<u32>,
    ) -> Result<(), String> {
        let _changing = self.changing.lock().await;
        let current = self.current(name)?.number;
        still_counts(name, current, seen)?;
        let version = version.unwrap_or(current);
        let (inner, wanted) = (self.clone(), name.to_owned());
        let switched = self.block(move || inner.store.switch(&wanted, version, off, now()));
        switched.await.map_err(|error| error.to_string())?;
        self.reload(name).await;
        Ok(())
    }

    async fn remove(self: &Arc<Self>, name: &str) -> Result<(), String> {
        self.current(name)?;
        let _changing = self.changing.lock().await;
        let (inner, wanted) = (self.clone(), name.to_owned());
        let removed = self.block(move || {
            inner.store.remove(&wanted)?;
            inner.outside.secrets.remove(&wanted)?;
            Ok::<_, sepulkit_store::StoreError>(())
        });
        removed.await.map_err(|error| error.to_string())?;
        self.reload(name).await;
        // Its programs may still be in there for a moment.
        self.stop_running(|it| *it.extension == *name);
        let (inner, gone) = (self.clone(), name.to_owned());
        self.runtime.spawn_blocking(move || {
            inner.outside.remove_folder(&gone);
        });
        Ok(())
    }

    /// Waits for the end of what's changing at the moment. Before that, the disk already knows which
    /// version counts, but nobody else does.
    pub async fn is_settled(&self) {
        drop(self.changing.lock().await);
    }

    /// Runs a change of what counts, and then makes it so.
    pub async fn change<T: Send + 'static>(
        self: &Arc<Self>,
        name: &str,
        act: impl FnOnce(&Store) -> Result<T, sepulkit_store::StoreError> + Send + 'static,
    ) -> Result<T, String> {
        let _changing = self.changing.lock().await;
        let inner = self.clone();
        let done = self.block(move || act(&inner.store)).await;
        let done = done.map_err(|error| error.to_string())?;
        self.reload(name).await;
        Ok(done)
    }

    /// Makes what's on disk count from now on.
    async fn reload(self: &Arc<Self>, name: &str) {
        let (inner, wanted) = (self.clone(), name.to_owned());
        let installed = match self.block(move || inner.store.get(&wanted)).await {
            Ok(installed) => installed,
            Err(error) => {
                tracing::error!(name, %error, "an extension can't be read");
                return;
            }
        };
        {
            let mut state = self.state();
            let mut before = state.entries.remove(name);
            let is_removed = before.as_ref().map(|it| it.version.is_removed.clone());
            let is_removed = is_removed.unwrap_or_default();
            // Whatever still runs can't leave anything behind for another one with this name.
            is_removed.store(installed.is_none(), Ordering::Relaxed);
            let mut entry = installed.map(|installed| Entry::new(installed, is_removed));
            if let (Some(before), Some(entry)) = (&mut before, &mut entry) {
                let is_same = before.version.since == entry.version.since;
                if is_same && entry.is_on() {
                    entry.runner = before.runner.take();
                    if let Some(runner) = &entry.runner {
                        entry.version = runner.version.clone();
                    }
                }
                entry.log = std::mem::take(&mut before.log);
            }
            let last = before.as_mut().and_then(Entry::retire);
            if let Some(entry) = &mut entry {
                entry.last = last;
            }
            state
                .entries
                .extend(entry.map(|entry| (name.to_owned(), entry)));
        }
        self.host.changed();
        self.show_all(name);
    }

    // --- Panels

    fn show<T>(
        self: &Arc<Self>,
        key: PanelKey,
        place: Place,
        client: u64,
        with: impl FnOnce(&PanelState) -> T,
    ) -> T {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let mut entry = entries.get_mut(&key.extension);
        let watched = panels.entry(key.clone()).or_insert_with(|| Watched {
            place: place.clone(),
            clients: BTreeMap::new(),
            state: PanelState {
                extension: key.extension.clone(),
                panel: key.panel.clone(),
                version: entry.as_ref().map_or(0, |entry| entry.version.number),
                ..PanelState::default()
            },
        });
        watched.place = place;
        let (is_new, before) = (watched.clients.is_empty(), watched.rows());
        watched.clients.insert(client, Rows::new());
        // If somebody else sees it already, there's nothing to do, unless this one needs other rows.
        let is_different = is_new || watched.rows() != before;
        if is_different
            && watched.announce(entry.as_deref(), &key)
            && let Some(entry) = &mut entry
        {
            self.draw(entry, panels, [&key]);
        }
        with(&panels[&key].state)
    }

    fn show_rows(self: &Arc<Self>, key: &PanelKey, client: u64, rows: Rows) -> Result<(), String> {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let watched = panels.get_mut(key);
        let watched = watched.filter(|watched| watched.clients.contains_key(&client));
        let watched = watched.ok_or("This panel isn't open.")?;
        let before = watched.rows();
        watched.clients.insert(client, rows);
        let is_different = watched.rows() != before;
        let entry = entries.get_mut(&key.extension);
        if let Some(entry) = entry.filter(|entry| is_different && entry.can_draw(key)) {
            self.draw(entry, panels, [key]);
        }
        Ok(())
    }

    fn moved(self: &Arc<Self>, to: &Place) {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let is_here = |key: &PanelKey| key.session == to.session;
        for (_, watched) in panels.iter_mut().filter(|(key, _)| is_here(key)) {
            watched.place = to.clone();
        }
        for key in panels.keys().filter(|key| is_here(key)) {
            let entry = entries.get_mut(&key.extension);
            if let Some(entry) = entry.filter(|entry| entry.can_draw(key)) {
                self.draw(entry, panels, [key]);
            }
        }
    }

    fn hide(&self, key: &PanelKey, client: u64) {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let Some(watched) = panels.get_mut(key) else {
            return;
        };
        watched.clients.remove(&client);
        if !watched.clients.is_empty() {
            return;
        }
        panels.remove(key);
        let entry = entries.get(&key.extension);
        if let Some(runner) = entry.and_then(|entry| entry.runner.as_ref()) {
            runner.send(Command::Hide {
                session: key.session,
                panel: key.panel.clone(),
            });
        }
    }

    /// Nobody sees the panels of this session any more.
    fn close_panels(&self, session: SessionId) {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        for (key, _) in panels.extract_if(|key, _| key.session == session) {
            let entry = entries.get(&key.extension);
            if let Some(runner) = entry.and_then(|entry| entry.runner.as_ref()) {
                let panel = key.panel;
                runner.send(Command::Hide { session, panel });
            }
        }
    }

    /// Lets the version that counts draw all panels of an extension that somebody sees.
    fn show_all(self: &Arc<Self>, name: &str) {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        let entry = entries.get_mut(name);
        for (key, watched) in panels.iter_mut().filter(|(key, _)| key.extension == name) {
            if !watched.announce(entry.as_deref(), key) {
                self.host.panel(key, &watched.state);
            }
        }
        let Some(entry) = entry else { return };
        let keys: Vec<_> = panels.keys().filter(|key| entry.can_draw(key)).collect();
        if !keys.is_empty() {
            self.draw(entry, panels, keys);
        }
    }

    /// Tells everyone who sees a panel of an extension why nothing happens there.
    fn show_problem(&self, name: &str, problem: &str) {
        let mut state = self.state();
        let panels = state.panels.iter_mut();
        for (key, watched) in panels.filter(|(key, _)| key.extension == name) {
            watched.state.problem = Some(problem.to_owned());
            self.host.panel(key, &watched.state);
        }
    }

    pub fn panel_changed(
        &self,
        version: &Version,
        key: &PanelKey,
        tree: Result<Box<RawValue>, String>,
    ) {
        let mut state = self.state();
        let State { entries, panels } = &mut *state;
        // It could be the last word of a process that doesn't count any more.
        let entry = entries.get(&*version.name);
        let counts = entry.is_some_and(|it| it.version.since == version.since);
        let Some(watched) = panels.get_mut(key).filter(|_| counts) else {
            return;
        };
        watched.state.version = version.number;
        match tree {
            Ok(tree) => {
                watched.state.tree = Some(tree);
                watched.state.problem = None;
            }
            Err(problem) => watched.state.problem = Some(problem),
        }
        // Under the lock, so that everything arrives in the right order.
        self.host.panel(key, &watched.state);
    }
}

impl Watched {
    /// Says what there is to say before a version draws this panel. Returns whether one can do that.
    fn announce(&mut self, entry: Option<&Entry>, key: &PanelKey) -> bool {
        let name = &key.extension;
        let panel = entry.and_then(|entry| entry.panel(&key.panel));
        if let Some(panel) = panel {
            self.state.title.clone_from(&panel.title);
        }
        let why = match entry {
            None => format!("There's no extension called {name} any more."),
            Some(entry) => match (entry.why_off(), panel) {
                (Some(why), _) => why,
                (None, None) => format!("{name} doesn't have this panel any more."),
                (None, Some(panel)) => {
                    self.state.keys = panel.keys;
                    return true;
                }
            },
        };
        self.state.tree = None;
        self.state.problem = Some(why);
        false
    }
}

impl Entry {
    fn can_draw(&self, key: &PanelKey) -> bool {
        self.is_on() && self.version.has_panel(key)
    }

    /// Returns whether it was the one that's running for the version that counts.
    fn forget_runner(&mut self, id: RunnerId) -> bool {
        self.runner.take_if(|runner| runner.id == id).is_some()
    }
}

fn show_command(key: &PanelKey, watched: &Watched, version: &Version) -> Command {
    let place = &watched.place;
    Command::Show {
        panel: key.panel.clone(),
        asking: asking(version, place, place.trusted),
        session: key.session,
        rows: watched.rows(),
    }
}

fn asking(version: &Version, place: &Place, may_change: bool) -> Asking {
    Asking {
        extension: version.name.clone(),
        session: place.session,
        needs: Arc::new(Needs::clone(&version.manifest.needs)),
        folder: place.folder.clone(),
        is_far: place.is_far,
        only_asks: false,
        may_change,
        is_confirmed: false,
    }
}

/// Whether what somebody has seen is still true.
fn still_counts(name: &str, current: u32, seen: Option<u32>) -> Result<(), String> {
    match seen {
        Some(seen) if seen != current => Err(format!(
            "By now, version {current} of {name} counts, and not version {seen}. So nothing has \
             changed."
        )),
        _ => Ok(()),
    }
}

/// The version to go back to: the one that this one has replaced, or the one before, and so on.
fn last_good_before(versions: &[VersionInfo], number: u32) -> Option<u32> {
    let find = |number| versions.iter().find(|version| version.number == number);
    let mut version = find(number)?;
    // Whoever goes back and forth can't make this a circle, because a version always follows an older
    // one.
    while let Some(before) = version.follows.and_then(find) {
        if before.broken.is_none() {
            return Some(before.number);
        }
        version = before;
    }
    None
}

/// Whether it says nothing about this Sepulkit, because another one is to blame.
fn is_about_another(setback: &Setback, fingerprint: &str) -> bool {
    match &setback.with {
        Some(with) => with != fingerprint,
        // Up to 0.8.0, only the words say so.
        None => OF_ANOTHER.iter().any(|words| setback.why.contains(words)),
    }
}

/// Why a version has failed, for its author.
pub fn describe(failure: &Failure) -> String {
    match failure.stack.is_empty() {
        true => failure.message.clone(),
        false => format!("{}\n{}", failure.message, failure.stack),
    }
}

fn json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

pub fn start(program: &Path, memory: u64) -> Result<Process, String> {
    Process::start(program, memory)
        .map_err(|error| format!("{} can't be started: {error}", program.display()))
}
