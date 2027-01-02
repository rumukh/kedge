//! What the host remembers besides the sessions, and what the user can set.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use sepulkit_core::{
    agent::ModelChoice,
    id::SessionId,
    message::{Cost, Usage},
    model::{CachePrices, ModelInfo, PriceStep, TokenPrices},
    time::Timestamp,
};
use sepulkit_link::{
    choices::What,
    files::real_path,
    place::{POWERSHELL, Place, SETTINGS, STRANGERS},
    remote::address::Address,
};
use sepulkit_tools::ForStrangers;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{handover::Wish, session::allow_all::AllowAll, sources::origin};

/// Clients get all models of a source if it has up to so many. Of all others, they only get those that somebody has
/// used, because the list goes to every window and to every phone.
const SHORT_LIST: usize = 20;

/// So many of those are remembered.
const MOST_USED: usize = 30;

/// A virus scanner or a backup may keep a file busy for a moment.
const LONGEST_BUSY: Duration = Duration::from_secs(5);

/// Written by the user, and read when the host starts. The host only changes what [`Self::write`]
/// can change.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The port of the WebSocket for other AHP clients. Without it, there's none.
    pub websocket_port: Option<u16>,
    /// The port for other devices, if it isn't the usual one.
    pub network_port: Option<u16>,
    /// The only address of this computer at which other devices can reach it. Without it, it's all
    /// of them.
    pub network_address: Option<IpAddr>,
    /// Whether devices may also connect from outside of private networks.
    pub network_public: bool,
    /// Where other devices can reach this one, if Sepulkit can't find that out by itself. For example
    /// because a router passes a port on.
    pub network_announce: Vec<Address>,
    /// Whether the sessions of other programs are imported before anyone needs them. If not, they're
    /// still in the list, but Sepulkit only gets a copy of those that the user opens. What counts
    /// without this, and without the next one, is up to [`Choices`](crate::choices::Choices).
    pub import_in_background: Option<bool>,
    /// Whether long conversations stay in the cache of Claude's server while the user is away. That
    /// costs a little, but far less than going on after the server has forgotten them.
    pub keep_cache: Option<bool>,
    /// Whether extensions start. If not, all of them are off until somebody switches them on. That
    /// helps if one of them is in the way.
    pub extensions: bool,
    /// Whether commands are locked in where the user doesn't trust the folder. If not, each of them asks there. It's off
    /// until that has run on a computer with Intel or AMD.
    pub lock: bool,
    /// Whether they're also locked in there if the user has allowed everything. Then nobody is asked, and the agent lets
    /// out what needs more.
    pub lock_with_allow_all: bool,
    // `administrator` is there as well, but `Place::check` reads it before there's a log.
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            websocket_port: None,
            network_port: None,
            network_address: None,
            network_public: false,
            network_announce: Vec::new(),
            import_in_background: None,
            keep_cache: None,
            extensions: true,
            lock: false,
            lock_with_allow_all: false,
        }
    }
}

impl Settings {
    /// The error is for the user.
    pub fn read(folder: &Path) -> Result<Self, String> {
        let path = folder.join(SETTINGS);
        read(&path)
            .map(Option::unwrap_or_default)
            .map_err(|error| format!("Can't read {}: {error}.", path.display()))
    }

    /// For when nobody can read them. Then the host does nothing by itself that the user may not
    /// want to pay for.
    pub fn careful() -> Self {
        Self {
            import_in_background: Some(false),
            keep_cache: Some(false),
            ..Self::default()
        }
    }

    pub fn of(&self, what: What) -> Option<bool> {
        match what {
            What::ImportAll => self.import_in_background,
            What::KeepCache => self.keep_cache,
        }
    }

    /// Changes these in the file, and leaves the rest of it as it is. Blocks.
    pub fn write(folder: &Path, changes: &[(What, bool)]) -> io::Result<()> {
        let path = folder.join(SETTINGS);
        // Some people keep such files elsewhere, and only have a link to them.
        let path = real_path(&path).unwrap_or(path);
        let mut settings: Map<String, Value> = read(&path)?.unwrap_or_default();
        for (what, is_on) in changes {
            let name = match what {
                What::ImportAll => "import_in_background",
                What::KeepCache => "keep_cache",
            };
            settings.insert(name.to_owned(), (*is_on).into());
        }
        write(&path, &settings)
    }
}

/// Changed only by the host.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub trusted_folders: Vec<PathBuf>,
    /// The folders that they don't trust, but where commands may use the internet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub online_folders: Vec<Online>,
    /// The model for new sessions. [`Self::prefer`] changes it.
    pub model: Option<ModelChoice>,
    /// The last one that the user has chosen from each of the other sources, see [`Self::next_model_of`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    models_before: Vec<ModelChoice>,
    /// Whether the user wanted a [long context](ModelChoice::long_context) the last time that there
    /// was a choice. Counts for new sessions and for those that don't know.
    pub long_context: Option<bool>,
    /// The same for Copilot. It counts until the user has chosen in Sepulkit.
    pub copilot_long_context: Option<bool>,
    /// The last known models of Copilot, so that everything works at once after a start, even offline.
    #[serde(with = "models")]
    pub models: Vec<ModelInfo>,
    /// The same for [other sources](crate::sources). They're apart from Copilot's, because earlier versions
    /// only know that one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    more_models: BTreeMap<String, Models>,
    /// The names of the other sources that there are. The host says it when it starts, so that's not in the
    /// file.
    #[serde(skip)]
    pub sources: Vec<String>,
    /// Those of them for which the user has given a key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub added_sources: Vec<AddedSource>,
    /// Which models somebody has used from a source that has [many](SHORT_LIST). The last one comes last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    used_models: Vec<String>,
    /// Whether the host has found somebody signed in to GitHub, also with another program, and they haven't
    /// signed out here since then. Only matters if there are other sources, because then, not everybody wants
    /// Copilot.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wants_copilot: bool,
    /// Whether everything that other programs had was imported once. Since then, hardly anything is
    /// missing in the store.
    pub has_imported: bool,
    /// The other versions of Sepulkit that somebody wants, or wanted not long ago.
    pub wishes: Vec<Wish>,
    /// What a new user has to say, see [`Choices`](crate::choices::Choices). Missing for whoever had
    /// Sepulkit before it asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub questions: Option<Questions>,
    /// Whether nothing asks the user before a call. Missing if it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_all: Option<AllowAll>,
    /// What only a newer version knows.
    #[serde(flatten)]
    pub more: Map<String, Value>,
}

/// See [`Memory::online_folders`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Online {
    folder: PathBuf,
    /// Counts for all sessions that start after this. Those from before may have read something private by then, so each
    /// of them has to ask itself.
    since: Timestamp,
    asked: Vec<SessionId>,
}

/// Somebody asks for the whole memory all the time, and there can be hundreds of them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
struct Models(#[serde(with = "models")] Arc<[ModelInfo]>);

/// Its key is [somewhere else](crate::keys).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AddedSource {
    pub id: String,
    /// What only a newer version knows.
    #[serde(flatten)]
    more: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Questions {
    pub import_all: Answer,
    pub keep_cache: Answer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    #[default]
    Open,
    /// The user has seen the question in a terminal, but hasn't said anything.
    Asked,
    /// It's in the settings.
    Given,
}

impl Questions {
    pub fn of(&mut self, what: What) -> &mut Answer {
        match what {
            What::ImportAll => &mut self.import_all,
            What::KeepCache => &mut self.keep_cache,
        }
    }
}

pub struct Remembered {
    path: PathBuf,
    /// There was nothing to remember yet, not even something damaged.
    is_new: bool,
    memory: Mutex<Memory>,
    /// Held while a change is saved. Whoever only wants to know something doesn't wait for that.
    changing: Mutex<()>,
}

impl Remembered {
    /// If the file is damaged, it's set aside. Everything in it can be found out or set again. The
    /// error is for the user.
    pub fn open(folder: &Path) -> Result<Self, String> {
        let path = folder.join("host.json");
        let start = Instant::now();
        let mut is_new = false;
        let memory = loop {
            let error = match read(&path) {
                Ok(memory) => {
                    is_new = memory.is_none();
                    break memory;
                }
                Err(error) => error,
            };
            if is_damage(&error) {
                tracing::error!(%error, "host.json is damaged, so the host starts without it");
                let aside = path.with_extension("damaged.json");
                if let Err(error) = fs::rename(&path, aside) {
                    tracing::warn!(%error, "couldn't set host.json aside");
                }
                break None;
            }
            // Without it, the next change would replace everything that's in there.
            if start.elapsed() > LONGEST_BUSY {
                return Err(format!("Can't read {}: {error}.", path.display()));
            }
            thread::sleep(Duration::from_millis(50));
        };
        Ok(Self {
            path,
            is_new,
            memory: Mutex::new(memory.unwrap_or_default()),
            changing: Mutex::new(()),
        })
    }

    /// Whether no host has ever remembered anything here.
    pub fn is_new(&self) -> bool {
        self.is_new
    }

    fn lock(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self) -> Memory {
        self.lock().clone()
    }

    /// Changes and saves it. If saving fails, nothing has changed. Blocks.
    pub fn change(&self, change: impl FnOnce(&mut Memory)) -> io::Result<()> {
        let changing = self.changing.lock();
        let _changing = changing.unwrap_or_else(PoisonError::into_inner);
        let before = self.get();
        let mut changed = before.clone();
        change(&mut changed);
        if changed != before {
            write(&self.path, &changed)?;
            *self.lock() = changed;
        }
        Ok(())
    }

    /// See [`Memory::sources`].
    pub fn set_sources(&self, sources: Vec<String>) {
        self.lock().sources = sources;
    }

    pub fn allow_all(&self) -> Option<AllowAll> {
        self.lock().allow_all
    }

    /// Whether there's still a model with this name. `None` if nobody knows any of its source yet.
    pub fn has_model(&self, id: &str) -> Option<bool> {
        let memory = self.lock();
        let is_certain = memory.knows_source_of(id);
        is_certain.then(|| memory.find_model(id).is_some())
    }

    /// See [`Memory::choose_again`].
    pub fn choose_again(&self, choice: &ModelChoice) -> Option<ModelChoice> {
        self.lock().choose_again(choice)
    }

    /// See [`ModelInfo::cost_of_new_effort`].
    pub fn cost_of_new_effort(&self, model: &str, tokens: u64) -> Option<Cost> {
        self.lock().find_model(model)?.cost_of_new_effort(tokens)
    }

    /// See [`ModelInfo::saved_by_cache`].
    pub fn saved_by_cache(&self, model: &str, used: &Usage) -> Option<Cost> {
        self.lock().find_model(model)?.saved_by_cache(used)
    }

    /// Whether the user trusts this folder or one above it. It has to be written like the ones
    /// from [`real_path`](sepulkit_link::files::real_path).
    pub fn is_trusted(&self, folder: &Path) -> bool {
        self.lock().trusted_folder(folder).is_some()
    }

    /// Whether the user trusts something that programs in this folder can change: a folder in it, or another worktree of
    /// its repository. What they leave there runs without a lock later, such as a hook. Nobody has to trust a chat, but
    /// it's the same for that.
    pub fn trusts_part_of(&self, folder: &Path, is_chat: impl Fn(&Path) -> bool) -> bool {
        let worktrees = sepulkit_paths::worktrees(folder);
        let memory = self.lock();
        let is_trusted = |it: &PathBuf| memory.trusted_folder(it).is_some() || is_chat(it);
        let mut inside = memory.trusted_folders.iter();
        inside.any(|it| is_within(it, folder)) || worktrees.iter().any(is_trusted)
    }

    /// Those about which they've said that.
    pub fn trusted_folders(&self) -> Vec<PathBuf> {
        self.lock().trusted_folders.clone()
    }

    /// See [`Memory::trusted_folder`].
    pub fn trusted_folder(&self, folder: &Path) -> Option<PathBuf> {
        self.lock().trusted_folder(folder).cloned()
    }

    /// Whether the user has agreed that commands in this folder use the internet, as far as this session may go by that.
    /// `begun` is `None` if it hasn't begun there.
    pub fn is_online(&self, folder: &Path, session: SessionId, begun: Option<Timestamp>) -> bool {
        let memory = self.lock();
        let mut online = memory.online_folders.iter();
        online.any(|it| {
            let is_later = begun.is_some_and(|begun| it.since < begun);
            is_same(&it.folder, folder) && (is_later || it.asked.contains(&session))
        })
    }
}

impl Memory {
    /// What counts where nobody has said how long a conversation may get.
    pub fn long_context(&self) -> Option<bool> {
        self.long_context.or(self.copilot_long_context)
    }

    /// What's known about the models of Copilot, or of another source.
    pub fn models_of(&self, source: Option<&str>) -> &[ModelInfo] {
        match source {
            None => &self.models,
            Some(source) => self.more_models.get(source).map_or(&[], |known| &known.0),
        }
    }

    pub fn set_models(&mut self, source: Option<&str>, models: Vec<ModelInfo>) {
        match source {
            None => self.models = models,
            Some(source) => drop(
                self.more_models
                    .insert(source.into(), Models(models.into())),
            ),
        }
    }

    /// The user has given a key for this one.
    pub fn add_source(&mut self, id: &str) {
        if !self.added_sources.iter().any(|it| it.id == id) {
            self.added_sources.push(AddedSource {
                id: id.into(),
                more: Map::new(),
            });
        }
        if !self.sources.iter().any(|it| it == id) {
            self.sources.push(id.into());
        }
    }

    /// Together with everything that's known about it. If new sessions had one of its models, they get another one:
    /// whoever removes it doesn't want to go there any more.
    pub fn remove_source(&mut self, id: &str) {
        let is_its = |model: &str| origin(model) == Some(id);
        self.added_sources.retain(|it| it.id != id);
        self.sources.retain(|it| it != id);
        self.used_models.retain(|model| !is_its(model));
        self.more_models.remove(id);
        self.models_before.retain(|choice| !is_its(&choice.model));
        if self.model.take_if(|choice| is_its(&choice.model)).is_some() {
            self.model = self.models_before.pop();
        }
    }

    /// From now on, new sessions get this one.
    pub fn prefer(&mut self, model: ModelChoice) {
        // An older version may have changed the last one without knowing of the others.
        for choice in self.model.take().into_iter().chain([model]) {
            let is_beside = |it: &ModelChoice| origin(&it.model) == origin(&choice.model);
            self.models_before.retain(|before| !is_beside(before));
            self.models_before.push(choice);
        }
        self.model = self.models_before.pop();
    }

    /// Somebody has chosen this one. Returns whether clients haven't had it in their list.
    pub fn use_model(&mut self, id: &str) -> bool {
        // They always have all of Copilot's.
        if origin(id).is_none() || self.models_beside(id).len() <= SHORT_LIST {
            return false;
        }
        let is_known = self.shown_models().any(|info| info.id == id);
        if self.used_models.last().is_none_or(|last| last != id) {
            self.used_models.retain(|used| used != id);
            self.used_models.push(id.into());
            let old = self.used_models.len().saturating_sub(MOST_USED);
            self.used_models.drain(..old);
        }
        !is_known
    }

    /// Those from the same source as this one.
    pub fn models_beside(&self, id: &str) -> &[ModelInfo] {
        let is_there = |origin: &&str| self.sources.iter().any(|it| it == origin);
        self.models_of(origin(id).filter(is_there))
    }

    pub fn find_model(&self, id: &str) -> Option<&ModelInfo> {
        self.models_beside(id).iter().find(|info| info.id == id)
    }

    /// Whether it's from a source that isn't there any more.
    pub fn has_lost_source_of(&self, id: &str) -> bool {
        let is_there = |origin: &str| self.sources.iter().any(|it| it == origin);
        origin(id).is_some_and(|origin| !is_there(origin)) && self.find_model(id).is_none()
    }

    /// Whether it's certain by now if this model exists.
    pub fn knows_source_of(&self, id: &str) -> bool {
        !self.models_beside(id).is_empty() || self.has_lost_source_of(id)
    }

    /// Copilot's come first.
    pub fn all_models(&self) -> impl Iterator<Item = &ModelInfo> {
        let others = self.sources.iter();
        let others = others.flat_map(|source| self.models_of(Some(source)));
        self.models.iter().chain(others)
    }

    /// The ones that clients get. If nobody has used any of a long list, it's at least the first one.
    pub fn shown_models(&self) -> impl Iterator<Item = &ModelInfo> {
        let others = self.sources.iter().flat_map(|source| {
            let all = self.models_of(Some(source));
            let is_used = |info: &&ModelInfo| self.used_models.contains(&info.id);
            let is_short = all.len() <= SHORT_LIST;
            let has_used = !is_short && all.iter().any(|info| is_used(&info));
            let all = all.iter().enumerate();
            let shown = all
                .filter(move |(index, info)| is_short || is_used(info) || !has_used && *index == 0);
            shown.map(|(_, info)| info)
        });
        self.models.iter().chain(others)
    }

    /// The same choice with what's known about the model now. `None` if there's no such model.
    pub fn choose_again(&self, choice: &ModelChoice) -> Option<ModelChoice> {
        let info = self.find_model(&choice.model)?;
        let effort = choice.effort.clone();
        let effort = effort.filter(|effort| info.efforts.contains(effort));
        let mut choice = ModelChoice::new(info, effort, choice.long_context);
        if choice.has_long_context() {
            choice.long_context = choice.long_context.or(self.long_context());
        }
        Some(choice)
    }

    /// The model for the next new session. If the last one doesn't exist any more, it's the first one of the
    /// same source. Another source is another company and has another price, so only the user goes there. If
    /// all of it is gone, it's still the last one, and its sessions say that they need another.
    pub fn next_model(&self) -> Option<ModelChoice> {
        let again = |info| self.choose_again(&ModelChoice::new(info, None, None));
        let Some(last) = &self.model else {
            return self.all_models().next().and_then(again);
        };
        let last = with_usual_context(last);
        match self.models_beside(&last.model).first() {
            Some(first) if !self.has_lost_source_of(&last.model) => {
                self.choose_again(&last).or_else(|| again(first))
            }
            // Nobody knows yet whether it still exists, or it doesn't.
            _ => Some(last),
        }
    }

    /// The same for what an agent or an automation starts that began with this source, because only the user goes from
    /// one to another: the last one that they've chosen there. `None` if it has no models any more.
    pub fn next_model_of(&self, source: Option<&str>) -> Option<ModelChoice> {
        let first = self.models_of(source).first()?;
        let mut chosen = self.model.iter().chain(&self.models_before);
        let last = chosen.find(|it| origin(&it.model) == source);
        let last = last.and_then(|last| self.choose_again(&with_usual_context(last)));
        last.or_else(|| self.choose_again(&ModelChoice::new(first, None, None)))
    }

    /// The folder because of which the user trusts this one. If there are several, the topmost.
    pub fn trusted_folder(&self, folder: &Path) -> Option<&PathBuf> {
        let trusted = self.trusted_folders.iter();
        let trusted = trusted.filter(|trusted| is_within(folder, trusted));
        trusted.min_by_key(|trusted| trusted.components().count())
    }

    /// Takes the trust in exactly this folder back, and the yes for the internet. Returns whether there was any trust.
    pub fn distrust(&mut self, folder: &Path) -> bool {
        let before = self.trusted_folders.len();
        self.trusted_folders.retain(|it| !is_same(it, folder));
        self.online_folders
            .retain(|it| !is_same(&it.folder, folder));
        self.trusted_folders.len() < before
    }

    /// The user has just agreed in this session that commands in this folder use the internet.
    pub fn go_online(&mut self, folder: &Path, session: SessionId, now: Timestamp) {
        let mut known = self.online_folders.iter_mut();
        match known.find(|it| is_same(&it.folder, folder)) {
            Some(known) if known.asked.contains(&session) => {}
            Some(known) => known.asked.push(session),
            None => self.online_folders.push(Online {
                folder: folder.into(),
                since: now,
                asked: vec![session],
            }),
        }
    }
}

/// What it takes to lock commands in, and whether the user wants that.
pub fn for_strangers(place: &Place) -> ForStrangers {
    let settings = Settings::read(&place.folder).unwrap_or_default();
    ForStrangers {
        projects: place.folder.join(STRANGERS),
        powershell: place.folder.join(POWERSHELL),
        are_wanted: settings.lock,
    }
}

/// How long a conversation may get is the same for all new ones, whatever it was there.
fn with_usual_context(choice: &ModelChoice) -> ModelChoice {
    ModelChoice {
        long_context: None,
        ..choice.clone()
    }
}

fn is_damage(error: &io::Error) -> bool {
    use io::ErrorKind::{InvalidData, UnexpectedEof};
    matches!(error.kind(), InvalidData | UnexpectedEof)
}

fn is_same(one: &Path, other: &Path) -> bool {
    is_within(one, other) && is_within(other, one)
}

fn is_within(folder: &Path, parent: &Path) -> bool {
    if !cfg!(windows) {
        return folder.starts_with(parent);
    }
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    lower(folder).starts_with(lower(parent))
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        // Some editors on Windows start a file with a mark.
        Ok(text) => Ok(serde_json::from_slice(
            text.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&text),
        )?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Either the old or the new content is there, whenever the power fails.
fn write(path: &Path, content: &impl Serialize) -> io::Result<()> {
    let unfinished = path.with_extension("new");
    let mut file = fs::File::create(&unfinished)?;
    file.write_all(&serde_json::to_vec_pretty(content)?)?;
    file.sync_all()?;
    drop(file);
    let mut tries = 0;
    loop {
        match fs::rename(&unfinished, path) {
            // A virus scanner or a backup may be looking at it.
            Err(error) if cfg!(windows) && tries < 20 => {
                tracing::debug!(%error, "couldn't replace {}, trying again", path.display());
                tries += 1;
                thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

mod models {
    use serde::{Deserializer, Serializer};

    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "ModelInfo")]
    struct Info {
        id: String,
        name: String,
        vendor: String,
        max_input_tokens: u64,
        max_output_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_request_bytes: Option<u64>,
        efforts: Vec<String>,
        accepts_images: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        accepts_audio: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        price_step: Option<PriceStep>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_minutes_from_start: Option<u32>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cache_renews: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        short_cache_minutes: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_effort_price: Option<Cost>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_prices: Option<CachePrices>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_prices: Option<TokenPrices>,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Saved(#[serde(with = "Info")] ModelInfo);

    pub fn serialize<S: Serializer>(models: &[ModelInfo], to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(models.iter().cloned().map(Saved))
    }

    pub fn deserialize<'de, D, T>(from: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
        T: FromIterator<ModelInfo>,
    {
        let models = Vec::<Saved>::deserialize(from)?;
        Ok(models.into_iter().map(|Saved(info)| info).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_remembers_across_starts() {
        let folder = tempfile::tempdir().unwrap();
        let trusted = real_path(folder.path()).unwrap();
        let price = Cost::credits(400_000);
        let model = ModelInfo {
            id: "m".into(),
            name: "M".into(),
            vendor: "v".into(),
            max_input_tokens: 1,
            max_output_tokens: 2,
            max_request_bytes: Some(3),
            efforts: vec!["low".into()],
            accepts_images: true,
            accepts_audio: true,
            price_step: Some(PriceStep {
                tokens: 1,
                input: 2.0,
                output: 1.5,
            }),
            cache_minutes: Some(60),
            cache_minutes_from_start: None,
            cache_renews: true,
            short_cache_minutes: Some(5),
            new_effort_price: Some(price),
            cache_prices: Some(CachePrices {
                found: price,
                forgotten: price,
            }),
            token_prices: Some(TokenPrices {
                input: price,
                output: price,
            }),
        };
        let remembered = Remembered::open(folder.path()).unwrap();
        assert!(!remembered.is_trusted(&trusted));
        let change = |memory: &mut Memory| {
            memory.trusted_folders.push(trusted.clone());
            memory.models.push(model);
        };
        remembered.change(change).unwrap();

        let again = Remembered::open(folder.path()).unwrap();
        assert_eq!(again.get(), remembered.get());
        assert!(again.is_trusted(&trusted));
        assert!(again.is_trusted(&trusted.join("src")));
        assert!(!again.is_trusted(trusted.parent().unwrap()));
        let mut sibling = trusted.clone().into_os_string();
        sibling.push("-other");
        assert!(!again.is_trusted(Path::new(&sibling)));
        if cfg!(windows) {
            let shouted = trusted.to_string_lossy().to_uppercase();
            assert!(again.is_trusted(Path::new(&shouted)));
        }
    }

    #[test]
    fn what_a_folder_can_change_counts_as_part_of_it() {
        let root = tempfile::tempdir().unwrap();
        let root = real_path(root.path()).unwrap();
        let [all, shop, tree] = ["all", "all/shop", "tree"].map(|name| root.join(name));
        let own = shop.join(".git/worktrees/tree");
        for folder in [&tree, &own, &root.join("settings")] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(own.join("gitdir"), tree.join(".git").to_str().unwrap()).unwrap();
        let remembered = Remembered::open(&root.join("settings")).unwrap();
        for (trusted, expected) in [
            (None, [false; 3]),
            (Some(&root.join("another")), [false; 3]),
            (Some(&shop.join("src")), [true, true, false]),
            (Some(&tree), [false, true, true]),
        ] {
            let trust = |memory: &mut Memory| {
                memory.trusted_folders = trusted.into_iter().cloned().collect();
            };
            remembered.change(trust).unwrap();
            let found = [&all, &shop, &tree].map(|it| remembered.trusts_part_of(it, |_| false));
            assert_eq!(found, expected, "{trusted:?}");
        }
        remembered
            .change(|memory| memory.trusted_folders.clear())
            .unwrap();
        // An agent can have made that worktree in the folder of a chat.
        assert!(remembered.trusts_part_of(&shop, |it| it == tree));
    }

    /// A session from before could have read something private by then.
    #[test]
    fn a_yes_for_the_internet_counts_for_later_sessions() {
        let (folder, other) = (Path::new("/made/up"), Path::new("/made/up/sub"));
        let at = |time| Timestamp(time);
        let [asking, earlier, later] = [(); 3].map(|()| SessionId::new());
        let root = tempfile::tempdir().unwrap();
        let remembered = Remembered::open(root.path()).unwrap();
        let online = |session, begun| remembered.is_online(folder, session, Some(at(begun)));
        assert!(!online(later, 30));
        let say_yes = |session, now| {
            let change = |memory: &mut Memory| memory.go_online(folder, session, at(now));
            remembered.change(change).unwrap();
        };
        say_yes(asking, 20);
        assert!(online(asking, 10) && online(later, 30));
        assert!(!online(earlier, 10));
        assert!(!remembered.is_online(other, later, Some(at(30))));
        assert!(!remembered.is_online(folder, later, None));
        say_yes(earlier, 40);
        assert!(online(asking, 10) && online(later, 30) && online(earlier, 10));

        let take_back = |memory: &mut Memory| _ = memory.distrust(folder);
        remembered.change(take_back).unwrap();
        assert!(!online(asking, 10) && !online(later, 30));
    }

    /// Earlier versions didn't know that some models cost more in a long conversation.
    #[test]
    fn what_an_earlier_version_has_saved_gets_todays_limits() {
        let info = |id: &str, price_step| ModelInfo {
            id: id.into(),
            name: id.into(),
            vendor: "v".into(),
            max_input_tokens: 872_000,
            max_output_tokens: 2,
            max_request_bytes: Some(3),
            efforts: vec!["low".into()],
            accepts_images: true,
            accepts_audio: false,
            price_step,
            cache_minutes: Some(30),
            cache_minutes_from_start: Some(12 * 60),
            cache_renews: false,
            short_cache_minutes: None,
            new_effort_price: None,
            cache_prices: None,
            token_prices: None,
        };
        let step = PriceStep {
            tokens: 272_000,
            input: 2.0,
            output: 1.5,
        };
        let old = r#"{"model":{"model":"gpt","effort":"low","max_input_tokens":872000,
            "accepts_images":true},"models":[{"id":"gpt","name":"gpt","vendor":"v",
            "max_input_tokens":872000,"max_output_tokens":2,"efforts":["low"],
            "accepts_images":true}]}"#;
        let mut memory: Memory = serde_json::from_str(old).unwrap();
        let before = memory.next_model().unwrap();
        assert_eq!(before.long_context, None);

        memory.models = vec![info("claude", None), info("gpt", Some(step))];
        for (sepulkit, copilot, expected) in [
            (None, None, None),
            (None, Some(true), Some(true)),
            (Some(false), Some(true), Some(false)),
        ] {
            memory.long_context = sepulkit;
            memory.copilot_long_context = copilot;
            let next = memory.next_model().unwrap();
            assert_eq!(
                (next.long_context, next.price_step, next.cache_minutes),
                (expected, Some(272_000), Some(30))
            );
            assert_eq!(next.max_request_bytes, Some(3));
            assert_eq!(next.effort.as_deref(), Some("low"));
            assert_eq!(memory.choose_again(&before), Some(next));
            // Whoever has chosen something keeps it.
            for chosen in [true, false] {
                let choice = ModelChoice {
                    long_context: Some(chosen),
                    ..before.clone()
                };
                let again = memory.choose_again(&choice).unwrap();
                assert_eq!(again.long_context, Some(chosen));
            }
        }

        // The last one is gone, and there's nothing to choose with this one.
        memory.models.pop();
        memory.long_context = Some(true);
        let next = memory.next_model().unwrap();
        assert_eq!((next.model.as_str(), next.long_context), ("claude", None));
    }

    #[test]
    fn each_source_has_its_own_models() {
        let info = |id: &str| ModelInfo {
            id: id.into(),
            name: id.into(),
            vendor: "v".into(),
            max_input_tokens: 1_000,
            max_output_tokens: 1_000,
            max_request_bytes: None,
            efforts: Vec::new(),
            accepts_images: true,
            accepts_audio: false,
            price_step: None,
            cache_minutes: None,
            cache_minutes_from_start: None,
            cache_renews: false,
            short_cache_minutes: None,
            new_effort_price: Some(Cost::dollars(0.01)),
            cache_prices: None,
            token_prices: None,
        };
        let folder = tempfile::tempdir().unwrap();
        let open = |sources: &[&str]| {
            let remembered = Remembered::open(folder.path()).unwrap();
            remembered.set_sources(sources.iter().map(ToString::to_string).collect());
            remembered
        };
        let next = |it: &Remembered| it.get().next_model().map(|next| next.model);
        let choose = |it: &Remembered, id: &str| {
            let choice = ModelChoice::unknown(id);
            it.change(|memory| memory.prefer(choice)).unwrap();
            next(it)
        };
        let remembered = open(&["one", "two"]);
        assert_eq!(
            (remembered.has_model("one/a"), next(&remembered)),
            (None, None)
        );
        // Nobody knows Copilot's models either, but this can't be one of them.
        assert_eq!(remembered.has_model("three/a"), Some(false));
        let models = ["one/a", "one/b"].map(info).to_vec();
        remembered
            .change(|memory| memory.set_models(Some("one"), models))
            .unwrap();
        // Nobody has chosen anything, so it's whatever there is.
        assert_eq!(next(&remembered).as_deref(), Some("one/a"));
        let change = |memory: &mut Memory| memory.set_models(None, vec![info("gpt")]);
        remembered.change(change).unwrap();
        assert_eq!(next(&remembered).as_deref(), Some("gpt"));

        for (id, is_there, and_then) in [
            ("one/b", Some(true), "one/b"),
            ("one/gone", Some(false), "one/a"),
            ("two/a", None, "two/a"),
            ("gone", Some(false), "gpt"),
            // There's no such source any more, and that's no reason to go to another one.
            ("three/a", Some(false), "three/a"),
        ] {
            assert_eq!(remembered.has_model(id), is_there, "{id}");
            assert_eq!(choose(&remembered, id).as_deref(), Some(and_then), "{id}");
        }

        let again = open(&["one", "two"]);
        assert_eq!(again.get(), remembered.get());
        let ids = |it: &Remembered| -> Vec<String> {
            let memory = it.get();
            memory.all_models().map(|info| info.id.clone()).collect()
        };
        assert_eq!(ids(&again), ["gpt", "one/a", "one/b"]);
        assert_eq!(
            again.cost_of_new_effort("one/a", 100),
            Some(Cost::dollars(1.0))
        );
        // Of a long list, clients only get what somebody has used.
        let shown = |it: &Remembered| -> Vec<String> {
            let memory = it.get();
            memory.shown_models().map(|it| it.id.clone()).collect()
        };
        let use_model = |id: &str| {
            let mut is_new = false;
            let change = |memory: &mut Memory| is_new = memory.use_model(id);
            again.change(change).unwrap();
            is_new
        };
        assert!(
            !use_model("one/b") && !use_model("gpt"),
            "all of these are there"
        );
        let many: Vec<_> = (0..50)
            .map(|number| info(&format!("two/{number}")))
            .collect();
        let change = |memory: &mut Memory| memory.set_models(Some("two"), many);
        again.change(change).unwrap();
        assert_eq!(shown(&again), ["gpt", "one/a", "one/b", "two/0"]);
        assert_eq!(again.get().all_models().count(), 53);
        assert!(!use_model("two/0"), "it's the one that everybody has");
        assert!(use_model("two/7") && use_model("two/3") && !use_model("two/7"));
        assert_eq!(
            shown(&again),
            ["gpt", "one/a", "one/b", "two/0", "two/3", "two/7"]
        );
        (10..50).for_each(|number| _ = use_model(&format!("two/{number}")));
        assert_eq!(shown(&again).len(), 3 + MOST_USED);
        assert_eq!(shown(&open(&["one", "two"])), shown(&again));
        let many = (0..50).map(|number| info(&format!("gpt-{number}")));
        let change = |memory: &mut Memory| memory.set_models(None, many.collect());
        again.change(change).unwrap();
        (0..50).for_each(|number| assert!(!use_model(&format!("gpt-{number}"))));
        assert_eq!(shown(&again).len(), 52 + MOST_USED);

        // What doesn't go to another source by itself gets the last one that the user has chosen there.
        let next_of = |it: &Remembered, source: Option<&str>| {
            let next = it.get().next_model_of(source);
            next.map(|next| next.model)
        };
        let of_each = |it: &Remembered| {
            let sources = [None, Some("one"), Some("two"), Some("three")];
            sources.map(|source| next_of(it, source).unwrap_or_default())
        };
        let models = ["gpt", "opus"].map(info).to_vec();
        let change = |memory: &mut Memory| memory.set_models(None, models);
        again.change(change).unwrap();
        for id in ["opus", "one/a", "two/3", "one/b", "two/7"] {
            choose(&again, id);
        }
        assert_eq!(of_each(&again), ["opus", "one/b", "two/7", ""]);
        assert_eq!(of_each(&open(&["one", "two"])), of_each(&again));
        choose(&again, "gone");
        assert_eq!(of_each(&again), ["gpt", "one/b", "two/7", ""]);
        // An older version doesn't know of the others, so it only changes this.
        let change = |memory: &mut Memory| memory.model = Some(ModelChoice::unknown("opus"));
        for id in ["gpt", "two/3"] {
            choose(&again, id);
        }
        again.change(change).unwrap();
        choose(&again, "one/b");
        assert_eq!(of_each(&again), ["opus", "one/b", "two/0", ""]);
        for id in ["gpt", "two/3"] {
            choose(&again, id);
        }

        // Somebody has removed a source. Nothing of it stays, and new sessions don't go there any more.
        let change = |memory: &mut Memory| {
            memory.add_source("one");
            memory.add_source("two");
            memory.remove_source("two");
        };
        again.change(change).unwrap();
        assert_eq!(next(&again).as_deref(), Some("gpt"));
        assert_eq!(of_each(&again), ["gpt", "one/b", "", ""]);
        let change = |memory: &mut Memory| memory.set_models(None, vec![info("gpt")]);
        again.change(change).unwrap();
        assert_eq!(ids(&again), ["gpt", "one/a", "one/b"]);
        let path = folder.path().join("host.json");
        let saved = fs::read_to_string(&path).unwrap();
        assert!(!saved.contains("two"), "{saved}");
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["added_sources"], serde_json::json!([{ "id": "one" }]));

        // An earlier version only finds what it knows, and keeps the rest.
        assert_eq!(saved["models"].as_array().unwrap().len(), 1);
        assert_eq!(ids(&open(&["two"])), ["gpt"]);
    }

    #[test]
    fn an_older_version_keeps_what_a_newer_one_has_written() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("host.json");
        fs::write(&path, r#"{ "has_imported": true, "dreams": [1, 2] }"#).unwrap();
        let remembered = Remembered::open(folder.path()).unwrap();
        let changed = remembered.change(|memory| memory.has_imported = false);
        changed.unwrap();
        let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["dreams"], serde_json::json!([1, 2]));
    }

    #[test]
    fn a_damaged_file_doesnt_stop_the_host() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("host.json"), "{").unwrap();

        let remembered = Remembered::open(folder.path()).unwrap();

        assert_eq!(remembered.get(), Memory::default());
        assert!(folder.path().join("host.damaged.json").exists());
        assert!(remembered.change(|memory| memory.model = None).is_ok());
    }

    #[test]
    fn a_file_that_cant_be_read_isnt_taken_for_a_damaged_one() {
        let folder = tempfile::tempdir().unwrap();
        // Not even root can read a folder like a file.
        fs::create_dir(folder.path().join("host.json")).unwrap();

        assert!(Remembered::open(folder.path()).is_err());
        assert!(folder.path().join("host.json").exists());
    }

    #[test]
    fn the_user_can_write_settings_by_hand() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(Settings::read(folder.path()), Ok(Settings::default()));

        let path = folder.path().join("settings.json");
        fs::write(&path, "\u{feff}{ \"websocket_port\": 4242 }").unwrap();
        let settings = Settings::read(folder.path()).unwrap();
        assert_eq!(settings.websocket_port, Some(4242));
        assert_eq!(settings.import_in_background, None);

        fs::write(&path, "{ websocket_port }").unwrap();
        assert!(Settings::read(folder.path()).is_err());
    }
}
