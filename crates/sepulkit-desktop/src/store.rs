//! What only the app knows, on the disk: settings, drafts, and what the window looked like.
//!
//! One thread writes everything, and only the newest state of each file. Each file is written anew
//! and then takes the place of the old one, so there's never half of one.

use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ahp_types::{common::Uri, state::ModelSelection};
use bytes::Bytes;
use sepulkit_core::{blob::BlobId, id::PromptId};
use sepulkit_editor::{Draft, Image};
use sepulkit_panels::names::{Tabs, Written};
use sepulkit_transcript::document::Position;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::{
    folder::{Folder, Workplace},
    host::Skill,
    image_file,
    key::{HostId, SessionKey},
    outbox::OnItsWay,
    sessions::By,
    settings::Settings,
    words,
};

const SETTINGS: &str = "settings.json";
const STATE: &str = "window.json";
const DRAFTS: &str = "drafts";
const IMAGES: &str = "images";

/// How long to wait before writing again what couldn't be written.
const PAUSE: Duration = Duration::from_secs(1);

/// Images that no draft has stay for so long, and this is also how often the app looks for them.
/// The user may bring one back, or another app may be about to save a draft with it.
const KEEP_IMAGES: Duration = Duration::from_secs(600);

/// The skills of so many folders are remembered.
const MOST_FOLDERS: usize = 100;

/// The same for places in chats.
const MOST_PLACES: usize = 300;

/// See [`Heard`]. Sepulkit doesn't keep that many.
const MOST_VERSIONS: usize = 50;

/// What the window looked like.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: Option<Place>,
    pub list: List,
    pub panels: Panels,
    /// The session that was on the screen, and its chat.
    pub shown: Option<(SessionKey, Uri)>,
    /// It was the page for a new session. So maybe it's nowhere else but in its draft.
    pub shown_is_new: bool,
    /// The skills that agents had in a folder, for a session that doesn't exist yet. The latest
    /// come last. See [`skills_key`] for how the folders are written.
    pub skills: Vec<(String, Vec<Skill>)>,
    /// Where the user was in a chat, unless that was the end. The latest come last.
    pub places: Vec<(SessionKey, Uri, Position)>,
    /// What the user has heard about versions of Sepulkit.
    pub heard: Heard,
}

/// What the user has heard about versions of Sepulkit.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Heard {
    /// The version that was running.
    pub version: Option<String>,
    /// Those that were running before. The last one is at the end.
    pub earlier: Vec<String>,
    /// The last change that has ended.
    pub change: Option<Uuid>,
}

impl Heard {
    /// Returns whether the user has had this version before, and then another one.
    pub fn learn(&mut self, version: &str) -> bool {
        let last = self.version.replace(version.to_owned());
        self.earlier.extend(last.filter(|last| last != version));
        let is_back = self.earlier.iter().any(|earlier| earlier == version);
        self.earlier.retain(|earlier| earlier != version);
        let surplus = self.earlier.len().saturating_sub(MOST_VERSIONS);
        self.earlier.drain(..surplus);
        is_back
    }
}

/// Where the window was, as GPUI measures it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub is_maximized: bool,
}

/// The list of sessions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct List {
    pub is_open: bool,
    pub width: f32,
    pub by: By,
    /// The groups that the user has closed.
    pub closed: Vec<String>,
    /// The sessions of which the user sees what's below them.
    pub open: Vec<SessionKey>,
}

impl Default for List {
    fn default() -> Self {
        Self {
            is_open: true,
            width: 280.0,
            by: By::default(),
            closed: Vec::new(),
            open: Vec::new(),
        }
    }
}

/// The place for panels of extensions, next to the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Panels {
    pub is_open: bool,
    pub width: f32,
    pub tabs: Tabs,
    /// What the user has written into them, and that's nowhere else.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<Written>,
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            is_open: false,
            width: 380.0,
            tabs: Tabs::default(),
            texts: Vec::new(),
        }
    }
}

/// Only the path for a folder on this computer. No path starts with the ID of another device.
fn skills_key(host: &HostId, folder: &Folder) -> String {
    match host.is_here() {
        true => folder.as_str().to_owned(),
        false => format!("{} {}", host.name(), folder.as_str()),
    }
}

impl State {
    pub fn learn_skills(&mut self, host: &HostId, folder: &Folder, skills: &[Skill]) {
        let key = skills_key(host, folder);
        self.skills.retain(|(known, _)| *known != key);
        self.skills.push((key, skills.to_vec()));
        let surplus = self.skills.len().saturating_sub(MOST_FOLDERS);
        self.skills.drain(..surplus);
    }

    pub fn skills_in(&self, host: &HostId, folder: &Folder) -> &[Skill] {
        let key = skills_key(host, folder);
        let mut known = self.skills.iter();
        let known = known.find(|(known, _)| *known == key);
        known.map_or(&[], |(_, skills)| skills)
    }

    /// Without a place, it's the end.
    pub fn remember_place(&mut self, session: &SessionKey, chat: &str, place: Option<Position>) {
        self.places
            .retain(|(key, it, _)| key != session || it != chat);
        if let Some(place) = place {
            self.places.push((session.clone(), chat.to_owned(), place));
        }
        let surplus = self.places.len().saturating_sub(MOST_PLACES);
        self.places.drain(..surplus);
    }

    pub fn place_in(&self, session: &SessionKey, chat: &str) -> Option<Position> {
        let mut known = self.places.iter();
        let known = known.find(|(key, it, _)| key == session && it == chat);
        known.map(|(_, _, place)| place.clone())
    }
}

/// What the user was writing in a chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub session: SessionKey,
    pub chat: Uri,
    #[serde(default)]
    pub draft: Draft,
    /// Prompts on their way to the host that the agent should get when it's done, not at once. An
    /// older version of Sepulkit only knows this about them, and not [`Self::outbox`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub later: Vec<PromptId>,
    /// All prompts on their way to the host, in this order. What they say is in the draft, except for
    /// those that the user has taken back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outbox: Vec<OnItsWay>,
    /// Those of the sent prompts in the draft that are commands of extensions. Nobody knows whether
    /// they have run, so they don't go out again by themselves.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orders: Vec<PromptId>,
    /// The session doesn't exist before its first prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
}

/// What the user has chosen for a new session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Start {
    pub folder: Option<Folder>,
    /// They don't want any folder.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_chat: bool,
    /// The user doesn't want to trust the folder.
    pub has_declined: bool,
    /// The user trusts it, but the host didn't know that yet.
    pub has_trusted: bool,
    pub model: Option<ModelSelection>,
}

impl Start {
    pub fn at(place: Workplace) -> Self {
        Self {
            is_chat: place == Workplace::Chat,
            folder: match place {
                Workplace::Folder(folder) => Some(folder),
                Workplace::Chat => None,
            },
            ..Self::default()
        }
    }

    /// `None` if they haven't chosen anything yet.
    pub fn place(&self) -> Option<Workplace> {
        match self.is_chat {
            true => Some(Workplace::Chat),
            false => self.folder.clone().map(Workplace::Folder),
        }
    }
}

impl Saved {
    /// Whether nothing would be lost without it.
    pub fn is_empty(&self) -> bool {
        self.draft.is_empty() && self.outbox.is_empty()
    }

    pub fn belongs_to(&self, session: &SessionKey, chat: &str) -> bool {
        self.session == *session && self.chat == chat
    }

    fn file(&self) -> String {
        file(&self.session, &self.chat)
    }
}

fn file(session: &SessionKey, chat: &str) -> String {
    let name = session.file_name();
    match chat == session.chat() {
        true => format!("{name}.json"),
        false => {
            let chat = SessionKey::new(&session.host, chat).file_name();
            format!("{name}.{chat}.json")
        }
    }
}

/// Everything that was there when the app was started.
#[derive(Debug, Default)]
pub struct Loaded {
    pub settings: Settings,
    pub state: State,
    /// Without the content of their images, see [`load_images`].
    pub drafts: Vec<Saved>,
    /// How often the app has ended lately without a reason, soon after its start.
    pub crashes: usize,
}

/// When the app was started, in milliseconds since 1970, as long as nobody knows whether that went
/// well.
const STARTS: &str = "starts.json";

/// Starts from longer ago have nothing to do with this one.
const FORGET_STARTS: Duration = Duration::from_secs(600);

/// Notes down that the app starts, and returns how many of the last starts have ended badly. This
/// doesn't wait for the [`Store`], because the next crash may come at once.
fn note_start(folder: &Path) -> usize {
    let path = folder.join(STARTS);
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_millis() as u64;
    let mut starts: Vec<u64> = read(&path, true).unwrap_or_default();
    let oldest = now.saturating_sub(FORGET_STARTS.as_millis() as u64);
    starts.retain(|start| (oldest..=now).contains(start));
    let crashes = starts.len();
    starts.push(now);
    let json = serde_json::to_vec(&starts).unwrap_or_default();
    // Nobody has made the folder before the first start.
    let written = fs::create_dir_all(folder).and_then(|()| fs::write(&path, json));
    if let Err(error) = written {
        tracing::warn!("can't write {}: {error}", path.display());
    }
    crashes
}

/// Whoever comes next shouldn't count the starts until now.
pub fn forget_starts(folder: &Path) {
    let _ = fs::remove_file(folder.join(STARTS));
}

impl Loaded {
    /// The session that was on the screen, if it exists already. If not, it's only a draft.
    pub fn shown(&self) -> Option<(SessionKey, Uri)> {
        let is_new = |shown: &(SessionKey, Uri)| {
            let mut new = self.drafts.iter().filter(|saved| saved.start.is_some());
            new.any(|saved| saved.belongs_to(&shown.0, &shown.1))
        };
        let shown = self.state.shown.as_ref();
        let shown = shown.filter(|shown| !self.state.shown_is_new && !is_new(shown));
        shown.cloned()
    }

    /// What has changed since all of this was saved.
    pub fn take(&mut self, late: Late) {
        let Late {
            drafts,
            shown,
            texts,
        } = late;
        self.state.panels.texts = texts;
        for draft in drafts {
            self.drafts
                .retain(|old| !old.belongs_to(&draft.session, &draft.chat));
            // The page for a new session can be on the screen before anything is in it.
            let is_page = draft.start.is_some()
                && matches!(&shown, Some((session, chat)) if draft.belongs_to(session, chat));
            if is_page || !draft.is_empty() {
                self.drafts.push(draft);
            }
        }
        let is_shown = |draft: &Saved| matches!(&shown, Some((session, chat)) if draft.belongs_to(session, chat));
        let mut new = self.drafts.iter().filter(|draft| draft.start.is_some());
        self.state.shown_is_new = new.any(is_shown);
        self.state.shown = shown;
    }
}

/// What the user was doing when the next app took over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Late {
    /// Of all sessions that are open, even if there's nothing in them.
    pub drafts: Vec<Saved>,
    /// The session on the screen and its chat.
    pub shown: Option<(SessionKey, Uri)>,
    /// What's only in the panels.
    pub texts: Vec<Written>,
}

/// Reads everything. Blocks.
pub fn load(folder: &Path) -> Loaded {
    let loaded = read_all(folder, true);
    remove_old_images(folder, Duration::ZERO, &mut HashSet::new());
    image_file::tidy_up(folder);
    loaded
}

/// The same while the folder still belongs to another app. So it changes nothing, not even what's
/// damaged or old.
pub fn look(folder: &Path) -> Loaded {
    read_all(folder, false)
}

fn read_all(folder: &Path, is_ours: bool) -> Loaded {
    let mut drafts = Vec::new();
    for entry in fs::read_dir(folder.join(DRAFTS))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = entry.path();
        if path.extension().is_some_and(|it| it == "json")
            && let Some(saved) = read::<Saved>(&path, is_ours)
        {
            drafts.push(saved);
        }
    }
    drafts.sort_by(|a, b| a.session.cmp(&b.session));
    Loaded {
        settings: read(&folder.join(SETTINGS), is_ours).unwrap_or_default(),
        state: read(&folder.join(STATE), is_ours).unwrap_or_default(),
        drafts,
        crashes: if is_ours { note_start(folder) } else { 0 },
    }
}

/// Something that can't be read is put aside instead of being overwritten, if it's ours.
fn read<T: DeserializeOwned>(path: &Path, is_ours: bool) -> Option<T> {
    let json = match fs::read(path) {
        Ok(json) => json,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::error!("can't read {}: {error}", path.display());
            return None;
        }
    };
    // Editors on Windows like to write one of these.
    let json = json.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&json);
    match serde_json::from_slice(json) {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::error!("{} is damaged: {error}", path.display());
            if is_ours {
                let _ = fs::rename(path, path.with_extension("damaged"));
            }
            None
        }
    }
}

/// Deletes images that no draft has, unless they're newer than this, and takes them out of `on_disk`.
fn remove_old_images(folder: &Path, keep: Duration, on_disk: &mut HashSet<BlobId>) {
    let before = SystemTime::now().checked_sub(keep).unwrap_or(UNIX_EPOCH);
    let removed = find_unused(folder, IMAGES, before).and_then(|old| {
        old.into_iter().try_for_each(|name| {
            fs::remove_file(folder.join(IMAGES).join(&name))?;
            on_disk.remove(&BlobId(name));
            Ok(())
        })
    });
    if let Err(error) = removed {
        tracing::warn!("can't delete old images: {error}");
    }
}

/// What's in this part of the `folder`, hasn't changed since `before`, and isn't in a draft either. Returns
/// the names, which have to be made of letters and digits. Blocks.
///
/// If a draft can't be read, nobody knows what it has, so this fails. A damaged one counts as well, because
/// somebody may repair it. So this looks for the names, and doesn't care what else is in there.
pub fn find_unused(folder: &Path, part: &str, before: SystemTime) -> io::Result<HashSet<String>> {
    let list = |name: &str| match fs::read_dir(folder.join(name)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        entries => entries?.collect::<io::Result<Vec<_>>>(),
    };
    let mut old = HashSet::new();
    for found in list(part)? {
        if found.metadata()?.modified()? <= before {
            old.extend(found.file_name().into_string());
        }
    }
    if old.is_empty() {
        return Ok(old);
    }
    for draft in list(DRAFTS)? {
        let draft = fs::read(draft.path())?;
        for word in draft.split(|byte| !byte.is_ascii_alphanumeric()) {
            old.remove(str::from_utf8(word).unwrap_or_default());
        }
    }
    Ok(old)
}

/// Reads the images of a draft. Blocks.
pub fn load_images(folder: &Path, draft: &mut Draft) {
    for image in draft.images_mut() {
        let path = image_path(folder, &image.blob);
        image.content = path.and_then(|path| fs::read(path).ok()).map(Bytes::from);
    }
}

/// Where the content of an image is. `None` if this can't be its name.
pub fn image_path(folder: &Path, blob: &BlobId) -> Option<PathBuf> {
    let is_plain = !blob.0.is_empty() && blob.0.bytes().all(|byte| byte.is_ascii_alphanumeric());
    is_plain.then(|| folder.join(IMAGES).join(&blob.0))
}

/// Writes on a thread of its own, so nothing in here takes time. Everything that was given to it
/// is on the disk before it ends. It's cheap to clone.
#[derive(Clone)]
pub struct Store {
    shared: Arc<Shared>,
    /// Ends the thread when the last one is gone.
    _writer: Arc<Writer>,
}

struct Writer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    folder: PathBuf,
    /// See [`KEEP_IMAGES`].
    keep_images: Duration,
    work: Mutex<Work>,
    wake: Condvar,
    problem: watch::Sender<Option<String>>,
    /// Another app has the folder.
    is_held: AtomicBool,
    /// Another app has had it, so what was on the disk may be gone.
    was_held: AtomicBool,
}

#[derive(Default)]
struct Work {
    settings: Option<Settings>,
    state: Option<State>,
    /// By the names of their files. `None` removes one.
    drafts: BTreeMap<String, Option<Saved>>,
    /// They want to know when all of this is written.
    waiting: Vec<oneshot::Sender<()>>,
    is_over: bool,
}

impl Work {
    fn is_empty(&self) -> bool {
        self.settings.is_none()
            && self.state.is_none()
            && self.drafts.is_empty()
            && self.waiting.is_empty()
    }

    /// Something couldn't be written. What came in the meantime is newer.
    fn put_back(&mut self, old: Self) {
        self.settings = self.settings.take().or(old.settings);
        self.state = self.state.take().or(old.state);
        for (name, draft) in old.drafts {
            self.drafts.entry(name).or_insert(draft);
        }
        self.waiting.extend(old.waiting);
    }
}

impl Store {
    pub fn new(folder: PathBuf) -> io::Result<Self> {
        Self::keeping_images(folder, KEEP_IMAGES)
    }

    fn keeping_images(folder: PathBuf, keep_images: Duration) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            folder,
            keep_images,
            work: Mutex::default(),
            wake: Condvar::new(),
            problem: watch::channel(None).0,
            is_held: AtomicBool::new(false),
            was_held: AtomicBool::new(false),
        });
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("store".into())
                .spawn(move || shared.write())?
        };
        let writer = Writer {
            shared: shared.clone(),
            thread: Some(thread),
        };
        Ok(Self {
            shared,
            _writer: writer.into(),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.shared.folder
    }

    /// Why nothing can be saved at the moment.
    pub fn problem(&self) -> watch::Receiver<Option<String>> {
        self.shared.problem.subscribe()
    }

    /// While it's held, nothing new gets to the disk, because the folder belongs to another app.
    /// What was given to it before still does.
    pub fn hold(&self, is_held: bool) {
        // Nobody is just about to change something when this returns.
        let _work = self.shared.work();
        self.shared.is_held.store(is_held, Ordering::Relaxed);
        self.shared.was_held.store(true, Ordering::Relaxed);
    }

    pub fn is_held(&self) -> bool {
        self.shared.is_held.load(Ordering::Relaxed)
    }

    /// The app works, or it ends as it should. If another one has the folder, that's about its own
    /// start.
    pub fn started_well(&self) {
        if !self.is_held() {
            forget_starts(self.folder());
        }
    }

    pub fn save_settings(&self, settings: &Settings) {
        self.shared
            .save(|work| work.settings = Some(settings.clone()));
    }

    pub fn save_state(&self, state: State) {
        self.shared.save(|work| work.state = Some(state));
    }

    /// Removes the file if there's nothing left to save.
    pub fn save_draft(&self, saved: Saved) {
        let name = saved.file();
        let saved = Some(saved).filter(|saved| !saved.is_empty());
        self.shared
            .save(|work| drop(work.drafts.insert(name, saved)));
    }

    pub fn remove_draft(&self, session: &SessionKey, chat: &str) {
        let name = file(session, chat);
        self.shared
            .save(|work| drop(work.drafts.insert(name, None)));
    }

    /// Is ready when everything until now is on the disk.
    pub fn written(&self) -> oneshot::Receiver<()> {
        let (sender, written) = oneshot::channel();
        self.shared.change(|work| work.waiting.push(sender));
        written
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.change(|work| work.is_over = true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Shared {
    fn work(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut Work)) {
        change(&mut self.work());
        self.wake.notify_one();
    }

    fn save(&self, save: impl FnOnce(&mut Work)) {
        self.change(|work| {
            if !self.is_held.load(Ordering::Relaxed) {
                save(work);
            }
        });
    }

    fn write(&self) {
        // These are on the disk.
        let mut images = HashSet::new();
        let mut looked = Instant::now();
        loop {
            let (mut work, is_over) = {
                let mut work = self.work();
                while work.is_empty() && !work.is_over {
                    work = self.wake.wait(work).unwrap_or_else(PoisonError::into_inner);
                }
                let is_over = work.is_over;
                (std::mem::take(&mut *work), is_over)
            };
            if self.was_held.swap(false, Ordering::Relaxed) {
                images.clear();
            }
            let has_drafts = !work.drafts.is_empty();
            let problem = self.write_all(&mut work, &mut images).err();
            // Not later: once somebody has heard that all of it is written, the folder may belong to
            // another app.
            if has_drafts && problem.is_none() && looked.elapsed() >= self.keep_images {
                looked = Instant::now();
                remove_old_images(&self.folder, self.keep_images, &mut images);
            }
            if let Some(problem) = &problem {
                tracing::error!("can't write to {}: {problem}", self.folder.display());
                self.problem.send_replace(Some(words::problem(problem)));
            } else {
                self.problem
                    .send_if_modified(|shown| shown.take().is_some());
                for waiting in work.waiting.drain(..) {
                    let _ = waiting.send(());
                }
            }
            if is_over {
                return;
            }
            if problem.is_some() {
                self.work().put_back(work);
                thread::sleep(PAUSE);
            }
        }
    }

    /// Takes away what's written.
    fn write_all(&self, work: &mut Work, images: &mut HashSet<BlobId>) -> io::Result<()> {
        if let Some(settings) = &work.settings {
            write_json(&self.folder.join(SETTINGS), settings)?;
            work.settings = None;
        }
        // A draft can move to another file. That one is there before the old one goes.
        let mut names: Vec<String> = work.drafts.keys().cloned().collect();
        names.sort_by_key(|name| work.drafts[name].is_none());
        for name in names {
            let path = self.folder.join(DRAFTS).join(&name);
            match &work.drafts[&name] {
                Some(saved) => {
                    for image in saved.draft.images() {
                        if !images.contains(&image.blob) {
                            write_image(&self.folder, image)?;
                            images.insert(image.blob.clone());
                        }
                    }
                    write_json(&path, saved)?;
                }
                None => match fs::remove_file(&path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    _ => {}
                },
            }
            work.drafts.remove(&name);
        }
        if let Some(state) = &work.state {
            write_json(&self.folder.join(STATE), state)?;
            work.state = None;
        }
        Ok(())
    }
}

/// Writes the images of a draft that another app gets. Blocks.
pub fn save_images(folder: &Path, draft: &Draft) -> io::Result<()> {
    let mut images = draft.images();
    images.try_for_each(|image| write_image(folder, image))
}

/// If it's there already, this doesn't touch the disk: its name says what's in it.
fn write_image(folder: &Path, image: &Image) -> io::Result<()> {
    let (Some(content), Some(path)) = (&image.content, image_path(folder, &image.blob)) else {
        return Ok(());
    };
    match fs::metadata(&path) {
        Ok(file) if file.len() == content.len() as u64 => Ok(()),
        _ => write_file(&path, content),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write_file(path, &serde_json::to_vec_pretty(value)?)
}

fn write_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let folder = path.parent().unwrap_or(path);
    fs::create_dir_all(folder)?;
    let new = path.with_extension("new");
    let mut file = fs::File::create(&new)?;
    file.write_all(content)?;
    // Otherwise, a power failure could leave an empty file with the right name.
    file.sync_all()?;
    drop(file);
    fs::rename(&new, path)
}

#[cfg(test)]
mod tests {
    use sepulkit_editor::{Part, Prompt};

    use super::*;
    use crate::{key::HostId, settings::Appearance};

    fn key(name: &str) -> SessionKey {
        SessionKey::new(&HostId::here(), &format!("ahp-session:/{name}"))
    }

    fn saved(name: &str, prompt: impl Into<Prompt>) -> Saved {
        let session = key(name);
        Saved {
            chat: session.chat(),
            session,
            draft: Draft::from(prompt.into()),
            later: Vec::new(),
            outbox: Vec::new(),
            orders: Vec::new(),
            start: None,
        }
    }

    fn picture(blob: &str) -> Part {
        Part::Image(Image {
            blob: BlobId(blob.into()),
            media_type: "image/png".into(),
            width: 1,
            height: 1,
            name: None,
            content: Some(Bytes::from_static(b"png")),
        })
    }

    #[test]
    fn starts_that_end_badly_are_counted() {
        let folder = tempfile::tempdir().unwrap();
        // Before the first start, there's nothing at all.
        let folder = folder.path().join("desktop");
        let start = || load(&folder).crashes;
        assert_eq!([start(), start(), start()], [0, 1, 2]);
        forget_starts(&folder);
        assert_eq!([start(), start()], [0, 1]);
        // Longer ago, or before somebody has changed the clock.
        fs::write(folder.join(STARTS), format!("[1, {}]", u64::MAX)).unwrap();
        assert_eq!([start(), start()], [0, 1]);
        fs::write(folder.join(STARTS), "?").unwrap();
        assert_eq!(start(), 0);
    }

    #[test]
    fn everything_is_there_again() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        let settings = Settings {
            appearance: Appearance::Dark,
            ..Settings::default()
        };
        let mut state = State {
            shown: Some((key("a"), "ahp-chat:/a".into())),
            ..State::default()
        };
        let skill = Skill {
            name: "review".into(),
            description: "Looks".into(),
        };
        let (here, there) = (HostId::here(), HostId::nobody());
        let work = Folder::new("/work");
        state.learn_skills(&here, &work, std::slice::from_ref(&skill));
        let first = saved("a", "Half a sen");
        let mut second = saved("b", "Another");
        second.start = Some(Start {
            folder: Some(work.clone()),
            ..Start::default()
        });
        store.save_settings(&settings);
        store.save_state(state.clone());
        store.save_draft(first.clone());
        store.save_draft(second.clone());
        drop(store);

        let loaded = load(folder.path());
        assert_eq!(loaded.settings, settings);
        assert_eq!(loaded.state, state);
        assert_eq!(loaded.state.skills_in(&here, &work), [skill]);
        assert_eq!(loaded.state.skills_in(&there, &work), []);
        assert_eq!(loaded.drafts, [first, second]);
    }

    #[test]
    fn a_chat_is_open_where_the_user_was() {
        let place = |share: f32| -> Position {
            let place = serde_json::json!({ "turn": "t", "part": 1, "row": 2, "share": share });
            serde_json::from_value(place).unwrap()
        };
        let (a, chat) = (key("a"), key("a").chat());
        let mut state = State::default();
        state.remember_place(&a, &chat, Some(place(0.25)));
        state.remember_place(&a, &chat, Some(place(0.5)));
        assert_eq!(state.places.len(), 1);
        assert_eq!(state.place_in(&a, &chat), Some(place(0.5)));
        assert_eq!(state.place_in(&a, "ahp-chat:/other"), None);
        for index in 0..MOST_PLACES {
            state.remember_place(&key(&index.to_string()), &chat, Some(place(0.0)));
        }
        assert_eq!(
            (state.places.len(), state.place_in(&a, &chat)),
            (MOST_PLACES, None)
        );
        state.remember_place(&key("7"), &chat, None);
        assert_eq!(state.places.len(), MOST_PLACES - 1);
    }

    #[test]
    fn a_draft_without_anything_goes_away() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        store.save_draft(saved("a", "Text"));
        store.written().blocking_recv().unwrap();
        assert_eq!(load(folder.path()).drafts.len(), 1);
        store.save_draft(saved("a", Prompt::default()));
        store.written().blocking_recv().unwrap();
        assert_eq!(load(folder.path()).drafts, []);
        store.remove_draft(&key("a"), &key("a").chat());
        store.written().blocking_recv().unwrap();
        assert_eq!(*store.problem().borrow(), None);
    }

    #[test]
    fn images_are_saved_once_and_only_as_long_as_somebody_needs_them() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        let prompt = |blob: &str| Prompt {
            parts: vec![picture(blob)],
        };
        store.save_draft(saved("a", prompt("aa")));
        store.save_draft(saved("b", prompt("bb")));
        store.written().blocking_recv().unwrap();
        let mut loaded = load(folder.path());
        let draft = &mut loaded.drafts[0].draft;
        assert_eq!(draft.images().next().unwrap().content, None);
        load_images(folder.path(), draft);
        assert_eq!(
            draft.images().next().unwrap().content.as_deref(),
            Some(&b"png"[..])
        );

        store.remove_draft(&key("a"), &key("a").chat());
        store.written().blocking_recv().unwrap();
        load(folder.path());
        assert!(!folder.path().join("images/aa").exists());
        assert!(folder.path().join("images/bb").exists());
        assert_eq!(image_path(folder.path(), &BlobId("../../x".into())), None);

        // Another app has had the folder in the meantime, and didn't need it.
        store.hold(true);
        fs::remove_file(folder.path().join("images/bb")).unwrap();
        store.hold(false);
        store.save_draft(saved("b", prompt("bb")));
        store.written().blocking_recv().unwrap();
        assert!(folder.path().join("images/bb").exists());
    }

    #[test]
    fn another_app_can_have_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        let mut new = saved("new", "Not sent yet");
        new.start = Some(Start::default());
        let mut state = State {
            shown: Some((new.session.clone(), new.chat.clone())),
            ..State::default()
        };
        store.save_draft(saved("a", "Before"));
        store.save_draft(new.clone());
        store.save_state(state.clone());
        let written = store.written();
        store.hold(true);
        store.save_draft(saved("a", "Too late"));
        store.save_draft(saved("b", "Too late"));
        written.blocking_recv().unwrap();
        store.written().blocking_recv().unwrap();

        fs::create_dir(folder.path().join(IMAGES)).unwrap();
        for name in ["images/aa", "drafts/b.json"] {
            fs::write(folder.path().join(name), "").unwrap();
        }
        let is_there = |name: &str| folder.path().join(name).exists();
        let mut loaded = look(folder.path());
        assert_eq!(loaded.drafts, [saved("a", "Before"), new.clone()]);
        assert!(!is_there(STARTS));
        assert!(is_there("images/aa") && is_there("drafts/b.json"));
        // It isn't a session yet, so nobody can open it.
        assert_eq!((loaded.shown(), &loaded.state), (None, &state));
        assert_eq!(load(folder.path()).drafts, loaded.drafts);
        assert!(!is_there("images/aa") && !is_there("drafts/b.json"));

        // Whether the other app has started well is its own business.
        assert!(is_there(STARTS));
        store.started_well();
        assert!(is_there(STARTS));

        // The user has sent the first one in the meantime, and written another one.
        let mut page = saved("page", Prompt::default());
        page.start = Some(Start::default());
        let other = Saved {
            session: key("other"),
            chat: key("other").chat(),
            ..page.clone()
        };
        let shown = Some((page.session.clone(), page.chat.clone()));
        let nothing = saved("a", Prompt::default());
        let text = Written {
            channel: "x-sepulkit-panel:/todo/main/a".into(),
            field: "new".into(),
            text: "Late".into(),
        };
        loaded.take(Late {
            drafts: vec![nothing, saved("b", "Late"), page.clone(), other],
            shown: shown.clone(),
            texts: vec![text.clone()],
        });
        assert_eq!(loaded.drafts, [new, saved("b", "Late"), page]);
        assert_eq!(loaded.state.panels.texts, [text]);
        assert_eq!((loaded.shown(), &loaded.state.shown), (None, &shown));

        store.hold(false);
        store.started_well();
        assert!(!is_there(STARTS));
        state.shown = Some((key("a"), key("a").chat()));
        store.save_state(state.clone());
        store.save_draft(saved("a", "After"));
        drop(store);
        let loaded = load(folder.path());
        assert_eq!(loaded.shown(), state.shown);
        assert_eq!(loaded.drafts[0], saved("a", "After"));
    }

    #[test]
    fn images_go_while_the_app_runs() {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::keeping_images(folder.path().to_owned(), Duration::ZERO).unwrap();
        let is_there = |image: &str| folder.path().join(IMAGES).join(image).exists();
        let save = |name: &str, images: &[&str]| {
            let parts = images.iter().map(|blob| picture(blob)).collect();
            store.save_draft(saved(name, Prompt { parts }));
            store.written().blocking_recv().unwrap();
        };
        save("a", &["own", "both"]);
        save("b", &["both"]);
        assert!(is_there("own") && is_there("both"));
        save("a", &[]);
        assert!(!is_there("own") && is_there("both"));
        // The user brings it back. The app still knows it, but it isn't on the disk any more.
        save("a", &["own"]);
        assert!(is_there("own"));

        // Nobody knows what's in something that can't be read.
        let unknown = folder.path().join("drafts/unknown.json");
        fs::create_dir(&unknown).unwrap();
        save("a", &[]);
        assert!(is_there("own"));
        fs::remove_dir(&unknown).unwrap();
        // Somebody may repair this one.
        let damaged = folder.path().join("drafts/c.damaged");
        fs::write(&damaged, r#"{ "blob": "own", "#).unwrap();
        save("b", &["both"]);
        load(folder.path());
        assert!(is_there("own"));
        fs::remove_file(damaged).unwrap();
        save("b", &["both"]);
        assert!(!is_there("own") && is_there("both"));
    }

    #[test]
    fn new_images_stay_for_a_while() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("images/aa");
        write_file(&path, b"png").unwrap();
        let mut known = HashSet::from([BlobId("aa".into())]);
        remove_old_images(folder.path(), KEEP_IMAGES, &mut known);
        assert!(path.exists() && known.len() == 1);
        let then = SystemTime::now() - KEEP_IMAGES;
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(then).unwrap();
        drop(file);
        remove_old_images(folder.path(), KEEP_IMAGES, &mut known);
        assert!(!path.exists() && known.is_empty());
    }

    #[test]
    fn what_cannot_be_read_is_put_aside() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join(SETTINGS), "{ \"appearance\": ").unwrap();
        fs::create_dir(folder.path().join(DRAFTS)).unwrap();
        fs::write(folder.path().join("drafts/a.json"), "").unwrap();
        let loaded = load(folder.path());
        assert_eq!(
            (loaded.settings, loaded.drafts),
            (Settings::default(), vec![])
        );
        let aside = fs::read_to_string(folder.path().join("settings.damaged"));
        assert_eq!(aside.unwrap(), "{ \"appearance\": ");
        assert!(folder.path().join("drafts/a.damaged").exists());
    }

    #[test]
    fn a_full_disk_is_no_reason_to_forget_something() {
        let folder = tempfile::tempdir().unwrap();
        // Nobody can write into a file as if it were a folder.
        fs::write(folder.path().join(DRAFTS), "").unwrap();
        let store = Store::new(folder.path().to_owned()).unwrap();
        let mut problem = store.problem();
        store.save_draft(saved("a", "Old"));
        store.save_draft(saved("a", "New"));
        let written = store.written();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            problem.wait_for(Option::is_some).await.unwrap();
            fs::remove_file(folder.path().join(DRAFTS)).unwrap();
            written.await.unwrap();
        });
        assert_eq!(*problem.borrow(), None);
        assert_eq!(load(folder.path()).drafts, [saved("a", "New")]);
    }
}
