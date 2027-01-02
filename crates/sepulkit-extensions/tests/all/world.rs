//! A stand-in for the host, and a session whose agent only does what tests want.

use std::{
    collections::HashMap,
    fs, io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use sepulkit_core::{
    blob::{BlobId, Blobs},
    id::{ExecutionId, GrantId, RequestId, SessionId},
    message::Part,
    time::Timestamp,
    tool::{CallCheck, Tool, ToolContext, ToolOutcome, Workplace},
};
use sepulkit_extension_messages::{Author, Event, PanelState, parts};
use sepulkit_extensions::{
    Cost, Ext, Extensions, Host, PanelKey, Parts, Place, Published, Suggestion,
};
use sepulkit_store::Store;
use sepulkit_tools::Tools;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::programs;

/// Writes down what extensions want from the host.
#[derive(Default)]
pub struct Noted {
    /// Happens once, as soon as something else counts.
    pub on_change: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub panels: Mutex<HashMap<PanelKey, PanelState>>,
    pub prompts: Mutex<Vec<String>>,
    pub suggestions: Mutex<Vec<Suggestion>>,
    /// Those of some sessions. For all others, it's the folder in which they work.
    pub projects: Mutex<HashMap<SessionId, PathBuf>>,
    pub costs: Mutex<Vec<Cost>>,
    /// How often a program has come or gone.
    pub running_changes: Mutex<usize>,
}

impl Host for Noted {
    fn changed(&self) {
        let act = self.on_change.lock().unwrap().take();
        if let Some(act) = act {
            act();
        }
    }

    fn panel(&self, key: &PanelKey, state: &PanelState) {
        let mut panels = self.panels.lock().unwrap();
        panels.insert(key.clone(), state.clone());
    }

    fn prompt(
        &self,
        _: SessionId,
        extension: &str,
        text: String,
        _: Option<GrantId>,
    ) -> BoxFuture<'static, Result<(), String>> {
        if text == "Refuse this" {
            return Box::pin(async { Err("The prompt wasn't sent: There's no model.".into()) });
        }
        let mut prompts = self.prompts.lock().unwrap();
        prompts.push(format!("{extension}: {text}"));
        Box::pin(async { Ok(()) })
    }

    fn suggest(&self, _: SessionId, suggestion: Suggestion) {
        self.suggestions.lock().unwrap().push(suggestion);
    }

    fn title(&self, _: SessionId) -> Option<String> {
        Some("A session".into())
    }

    fn project(&self, session: SessionId) -> Option<PathBuf> {
        self.projects.lock().unwrap().get(&session).cloned()
    }

    fn costs(&self, since: Timestamp) -> Result<Vec<Cost>, String> {
        let mut costs = self.costs.lock().unwrap().clone();
        costs.retain(|cost| cost.time >= since.0);
        Ok(costs)
    }

    fn running_changed(&self, _: SessionId) {
        *self.running_changes.lock().unwrap() += 1;
    }
}

/// Nobody looks at them.
struct NoBlobs;

impl Blobs for NoBlobs {
    fn read(&self, _: &BlobId) -> io::Result<Bytes> {
        Err(io::ErrorKind::NotFound.into())
    }

    fn write(&self, content: &[u8]) -> io::Result<BlobId> {
        Ok(BlobId(format!("{} bytes", content.len())))
    }
}

pub struct World {
    // The order matters, because the folder can only go when nobody uses it any more.
    pub extensions: Extensions,
    pub host: Arc<Noted>,
    store: Store,
    folder: TempDir,
}

pub const LINGER: Duration = Duration::from_millis(300);

impl World {
    pub fn new() -> Self {
        Self::open(tempfile::tempdir().unwrap())
    }

    fn open(folder: TempDir) -> Self {
        fs::create_dir_all(folder.path().join("project")).unwrap();
        let store = Store::open(folder.path(), Duration::from_secs(10)).unwrap();
        let host = Arc::new(Noted::default());
        let extensions = Extensions::new(Parts {
            store: store.extensions().unwrap(),
            folder: folder.path().into(),
            programs: programs::programs(),
            access: Tools::new(Vec::new()).unwrap().access(),
            host: host.clone(),
            runtime: tokio::runtime::Handle::current(),
            linger: LINGER,
            are_off: false,
        });
        Self {
            extensions,
            host,
            store,
            folder,
        }
    }

    async fn close(self) -> TempDir {
        let Self {
            extensions,
            store,
            folder,
            ..
        } = self;
        drop((extensions, store));
        // The tasks of extensions that still run need a moment.
        tokio::time::sleep(Duration::from_millis(100)).await;
        folder
    }

    /// Like the host after a restart.
    pub async fn restart(self) -> Self {
        Self::open(self.close().await)
    }

    /// As if this many minutes had passed since the last version was published.
    pub async fn wait_minutes(self, minutes: i64) -> Self {
        let change = "UPDATE versions SET created = created - ?1";
        self.restart_with(change, [minutes * 60_000]).await
    }

    /// As if the last host had been an older one, in which this source was fine.
    pub async fn update(self, version: u32, old_source: &str) -> Self {
        let change = "UPDATE versions SET checked = 'old',
                      source = CASE number WHEN ?1 THEN ?2 ELSE source END";
        self.restart_with(change, (version, old_source)).await
    }

    /// As if this was an older Sepulkit, which doesn't know something that all versions need.
    pub async fn go_back(self) -> Self {
        let change = "UPDATE versions SET checked = 'another',
                      source = replace(source, 'sleep, text', 'slumber, sleep, text')";
        self.restart_with(change, []).await
    }

    /// The other way round.
    pub async fn come_back(self) -> Self {
        let change = "UPDATE versions SET
                      source = replace(source, 'slumber, sleep, text', 'sleep, text')";
        self.restart_with(change, []).await
    }

    /// As if it was another Sepulkit that has found out what's broken. `changes` says what it does
    /// differently when it writes that down.
    pub async fn was_another(self, changes: &Value) -> Self {
        let change = "UPDATE versions SET broken = json_patch(broken, ?1)";
        self.restart_with(change, [changes.to_string()]).await
    }

    async fn restart_with(self, change: &str, params: impl rusqlite::Params) -> Self {
        let folder = self.close().await;
        let db = rusqlite::Connection::open(folder.path().join("extensions.db")).unwrap();
        db.execute(change, params).unwrap();
        drop(db);
        Self::open(folder)
    }

    /// Whose states of an extension are on the disk.
    pub fn saved_states(&self, extension: &str) -> Vec<String> {
        let db = rusqlite::Connection::open(self.folder.path().join("extensions.db")).unwrap();
        let owners = "SELECT session FROM states WHERE name = ?1";
        let mut owners = db.prepare(owners).unwrap();
        let owners = owners.query_map([extension], |row| row.get(0)).unwrap();
        owners.collect::<Result<_, _>>().unwrap()
    }

    /// Another folder than the one in which sessions usually work.
    pub fn folder(&self, name: &str) -> PathBuf {
        let folder = self.folder.path().join(name);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    pub fn session(&self) -> Session<'_> {
        self.session_with(SessionId::new())
    }

    pub fn session_with(&self, id: SessionId) -> Session<'_> {
        Session {
            world: self,
            place: Place {
                session: id,
                folder: self.folder.path().join("project"),
                trusted: true,
                is_far: false,
            },
            ext: Ext::new(self.extensions.clone()),
            internet: AtomicBool::default(),
        }
    }

    /// Publishes something as the user. Whatever it wants is fine.
    pub async fn publish(&self, source: &str) -> u32 {
        let prepared = self.extensions.prepare(source, "test.ts").await;
        let prepared = prepared.unwrap_or_else(|unfit| panic!("{}", unfit.problems.join("\n\n")));
        let all = self.extensions.list();
        let name = &prepared.manifest.name;
        let known = all.iter().find(|it| it.manifest.name == *name);
        let known = known.map(|it| it.newest);
        let author = Author::default();
        let published = self.extensions.publish(&prepared, &author, "", known);
        match published.await {
            Ok(Published::Version(version)) => version,
            other => panic!("{other:?}"),
        }
    }
}

/// A session and its agent.
pub struct Session<'a> {
    world: &'a World,
    pub place: Place,
    pub ext: Ext,
    /// Whether commands may use the internet, although they're locked in.
    pub internet: AtomicBool,
}

impl Session<'_> {
    fn workplace(&self) -> Workplace {
        Workplace {
            session: self.place.session,
            request: RequestId::new(),
            folder: self.place.folder.clone(),
            scratch: self.world.folder.path().join("scratch"),
            trusted: self.place.trusted,
            allows_all: false,
            locks: false,
            is_from_trusted: false,
            internet: self.internet.load(Ordering::Relaxed),
            time_zone: None,
            work: None,
            trusted_folder: None,
            state: None,
            shell_folder: None,
            temporary: std::env::temp_dir(),
        }
    }

    pub fn context(&self, approved: Option<String>, cancel: CancellationToken) -> ToolContext {
        ToolContext {
            execution: ExecutionId::new(),
            approved,
            place: self.workplace(),
            scratch: self.world.folder.path().join("scratch"),
            blobs: Arc::new(NoBlobs),
            cancel,
            detach: CancellationToken::new(),
            live_output: Arc::new(|_| {}),
            instructions: Arc::new(|_| Vec::new()),
        }
    }

    pub fn check(&self, tool: &str, arguments: Value) -> Result<CallCheck, String> {
        let arguments = json!({ "tool": tool, "arguments": arguments.to_string() });
        let workplace = self.workplace();
        // The host does this on a thread that may block, too.
        tokio::task::block_in_place(|| self.ext.check(&arguments, &workplace))
    }

    /// Does what the loop does, with a user who allows everything. Returns whether it went well, and
    /// the text for the agent.
    pub async fn call(&self, tool: &str, arguments: Value) -> (bool, String) {
        match self.outcome(tool, arguments).await {
            Ok(outcome) => (!outcome.is_error, text(&outcome)),
            Err(problem) => (false, problem),
        }
    }

    /// The same with everything that Sepulkit knows about it. The error is why it can't run.
    pub async fn outcome(&self, tool: &str, arguments: Value) -> Result<ToolOutcome, String> {
        let checked = self.check(tool, arguments.clone())?;
        let arguments = json!({ "tool": tool, "arguments": arguments.to_string() });
        let context = self.context(checked.needs_approval, CancellationToken::new());
        Ok(self.ext.run(arguments, context).await)
    }

    pub async fn ok(&self, tool: &str, arguments: Value) -> String {
        let (is_fine, text) = self.call(tool, arguments).await;
        assert!(is_fine, "{tool}: {text}");
        text
    }

    pub async fn err(&self, tool: &str, arguments: Value) -> String {
        let (is_fine, text) = self.call(tool, arguments).await;
        assert!(!is_fine, "{tool}: {text}");
        text
    }

    /// Writes a file into the folder of the session.
    pub fn file(&self, name: &str, source: &str) -> PathBuf {
        let file = self.place.folder.join(name);
        fs::write(&file, source).unwrap();
        file
    }

    pub fn key(&self, panel: &str) -> PanelKey {
        let (extension, panel) = panel.split_once('.').unwrap();
        PanelKey {
            session: self.place.session,
            extension: extension.into(),
            panel: panel.into(),
        }
    }

    pub fn show(&self, panel: &str) {
        let (key, place) = (self.key(panel), self.place.clone());
        let extensions = &self.world.extensions;
        extensions.show(key, place, 1, |_| ()).unwrap();
    }

    pub async fn click(&self, panel: &str, id: &str) -> Result<(), String> {
        let event = Event::Click { id: id.into() };
        let extensions = &self.world.extensions;
        let done = extensions.event(&self.key(panel), event, None).await;
        done.map_err(|trouble| trouble.to_string())
    }

    /// What the user sees in a panel, and the problem with it if there's one.
    pub fn look(&self, panel: &str) -> String {
        let panels = self.world.host.panels.lock().unwrap();
        let Some(state) = panels.get(&self.key(panel)) else {
            return String::new();
        };
        let tree = state.tree.as_ref().map(|tree| {
            let part = parts::Part::read(tree.get()).unwrap();
            parts::as_text(&part)
        });
        let problem = state.problem.clone().unwrap_or_default();
        format!("{}\n{problem}", tree.unwrap_or_default())
    }

    /// Waits until the user sees this.
    pub async fn sees(&self, panel: &str, expected: &str) {
        for _ in 0..600 {
            if self.look(panel).contains(expected) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let last = self.look(panel);
        panic!("expected {expected:?} in {panel}, but there is:\n{last}");
    }
}

pub fn text(outcome: &ToolOutcome) -> String {
    let parts = outcome.parts.iter().map(|part| match part {
        Part::Text(text) => text.as_str(),
        Part::Image { .. } => "(image)",
        Part::File { .. } => "(recording)",
    });
    parts.collect()
}
