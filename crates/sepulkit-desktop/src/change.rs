//! The app changes to another version of itself, together with the host.
//!
//! 1. The next app starts and gets the session from the host that's on the screen. Nobody sees it.
//! 2. As soon as the user isn't typing, this app saves everything, lets go of its folder, and tells
//!    the next one where its window is.
//! 3. The next one reads that and paints its window behind this one.
//! 4. It hears what the user has written in the meantime, and comes to the front.
//! 5. This one stays for a while without a window. If the next one doesn't work, the supervisor
//!    hears of it, and the last version comes back.
//!
//! Until the fourth step is done, this window stays where it is and does what it always does.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use sepulkit_link::{
    extension::HostState,
    pipe::{self, Lines, Listener, Stream},
    place::Place,
};
use sepulkit_supervisor::{
    client,
    files::retry,
    launch::{IN_THE_WAY, LAUNCHED, PROBLEM},
    message::{ToClient, ToSupervisor},
    platform, start,
    state::Version,
    update::Updater,
    version::{Versions, program},
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf},
    process::{Child, ChildStdout, Command},
    task::spawn_blocking,
    time::{sleep, timeout},
};
use uuid::Uuid;

use crate::store::{Heard, Late};

/// Tells an app that it takes over from another one, which listens at the pipe with the name after
/// this.
pub const NEXT: &str = "--next";

/// Tells an app that it mustn't change to the version with the name after this. That one's window
/// doesn't work.
pub const WITHOUT: &str = "--without";

/// The next app says this when its window is painted. Nobody sees it behind this one.
const PAINTED: &str = "painted";

/// And this when it's in the place of this one.
const SHOWN: &str = "shown";

/// Whether the next app still does something, and its answer.
const HELLO: &str = "hello";

/// How long the next app may take until it's ready. The supervisor has started it before, so no
/// virus scanner has to look at it any more.
const LONGEST_START: Duration = Duration::from_secs(120);

/// How long it may take for each step from there until its window is there.
const LONGEST_STEP: Duration = Duration::from_secs(30);

/// How long it may take to answer. If it takes longer, its window hangs.
const LONGEST_ANSWER: Duration = Duration::from_secs(30);

/// How long this app watches the next one.
const GUARD: Duration = Duration::from_secs(60);

const PATIENCE: Duration = Duration::from_secs(5);

/// The longest message of one app to the other, in bytes. A draft can be long.
const LONGEST: usize = 256 * 1024 * 1024;

/// What the next app can't find on the disk. Another version may have written it, and the same is
/// true for [`Late`], so both only grow.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Legacy {
    /// The number of this window, so that the next one can take its place among all others.
    pub window: u64,
    pub is_full_screen: bool,
}

/// Which versions of the app there are.
#[derive(Clone, Debug)]
pub struct Versioned {
    pub place: Place,
    versions: Versions,
    /// The one of this app.
    pub own: Version,
}

impl Versioned {
    /// `own` is the folder of this program.
    pub fn new(place: Place, own: &Path) -> Self {
        let versions = Versions::of(&place.folder);
        let own = versions.at(own);
        Self {
            place,
            versions,
            own,
        }
    }

    /// Whether this app comes from Sepulkit's folder. If not, somebody is working on it, and may want
    /// to use it with another version of the host.
    pub fn is_installed(&self) -> bool {
        self.own.folder.is_none()
    }

    /// The app of another version. `None` if that one has none. Blocks.
    pub fn app_of(&self, version: &str) -> Option<PathBuf> {
        let folder = Path::new(version);
        let version = Version {
            name: version.to_owned(),
            // One that runs where it was built has a path for a name.
            folder: folder.is_absolute().then(|| folder.to_owned()),
        };
        let app = self.versions.program(&version, program::DESKTOP);
        // There can be two names for the same one.
        let own = self.versions.program(&self.own, program::DESKTOP);
        let own = fs::canonicalize(own).ok();
        let canonical = fs::canonicalize(&app).ok()?;
        (own != Some(canonical)).then_some(app)
    }

    /// The program that starts whichever version of the app counts. Blocks.
    pub fn launcher(&self) -> PathBuf {
        let own = self.versions.folder(&self.own);
        start::lasting(&self.place, &own, program::DESKTOP)
    }

    /// For whoever wants a later release.
    pub fn updater(&self) -> Updater {
        Updater {
            sepulkit: self.versions.program(&self.own, program::CLI),
            place: self.place.clone(),
        }
    }

    /// Tells the supervisor that the window of a version doesn't work, until it has heard it.
    pub async fn report(&self, version: &str, problem: &str) {
        let failed = ToSupervisor::WindowFailed {
            id: Uuid::now_v7(),
            version: Version {
                name: version.to_owned(),
                folder: Path::new(version).is_absolute().then(|| version.into()),
            },
            problem: format!("Its window doesn't work. {problem}"),
        };
        let start = Instant::now();
        while start.elapsed() < GUARD {
            let answer = client::ask(&self.place.pipe, &failed, PATIENCE).await;
            if matches!(answer, Ok(ToClient::Accepted)) {
                return;
            }
            sleep(Duration::from_millis(500)).await;
        }
        tracing::error!("no supervisor wants to hear that the window doesn't work");
    }
}

/// What the user should know about versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notable {
    /// Sepulkit is another version than before. This is what's new, if anybody has said that.
    New(String),
    /// It's still the version that it was, or it is again, for this reason.
    Failed(String),
}

/// What's new since the user has heard of something for the last time. Remembers that they hear it
/// now. `own` is the version of the app: if the host has another one, a window of that one comes in
/// a moment and says it.
pub fn news(host: &HostState, own: Option<&str>, heard: &mut Heard) -> Vec<Notable> {
    let mut news = Vec::new();
    let known = heard.clone();
    let mut is_back = false;
    if let Some(running) = &host.running {
        if own.is_some_and(|own| *own != running.name) {
            return news;
        }
        is_back = heard.learn(&running.name);
    }
    // Whoever hasn't had a window yet doesn't have to know what was before.
    let is_first = known.version.is_none();
    let mut has_failed = false;
    if let Some(last) = &host.last_change {
        heard.change = Some(last.news_id());
        if let Some(problem) = &last.problem
            && known.change != heard.change
            && !is_first
            // If the user has changed their mind, there's nothing to complain about.
            && !last.is_wanted
        {
            has_failed = true;
            let (from, to) = (&last.from, &last.to);
            news.push(Notable::Failed(match last.was_fine {
                true => {
                    format!("The version {to} had trouble, so Sepulkit is {from} again. {problem}")
                }
                false => format!("Sepulkit is still the version {from}, and not {to}. {problem}"),
            }));
        }
    }
    if let Some(running) = &host.running
        && known.version.as_ref() != Some(&running.name)
        && !is_first
        && !has_failed
    {
        let about = running.about.clone().filter(|_| !is_back);
        news.push(Notable::New(about.unwrap_or_else(|| {
            let when = if is_back { "again" } else { "now" };
            format!("It's the version {} {when}.", running.name)
        })));
    }
    news
}

/// The connection between the two. Each message is a line.
struct Talk {
    lines: Lines<ReadHalf<Stream>>,
    answer: WriteHalf<Stream>,
}

impl Talk {
    fn new(stream: Stream) -> Self {
        let (lines, answer) = tokio::io::split(stream);
        let lines = Lines::new(lines, LONGEST);
        Self { lines, answer }
    }

    async fn say(&mut self, words: &str) -> io::Result<()> {
        let line = format!("{words}\n");
        self.answer.write_all(line.as_bytes()).await?;
        self.answer.flush().await
    }

    /// `None` if the other one has gone.
    async fn hear(&mut self) -> io::Result<Option<String>> {
        let line = self.lines.next().await?;
        Ok(line.map(|line| String::from_utf8_lossy(line).into_owned()))
    }
}

/// Like `timeout`, but it goes on for a while after the computer was asleep.
async fn patiently<T>(patience: Duration, work: impl Future<Output = T>) -> Option<T> {
    let mut work = std::pin::pin!(work);
    for _ in 0..2 {
        if let Ok(done) = timeout(patience / 2, &mut work).await {
            return Some(done);
        }
    }
    None
}

/// Where the next app comes to when it's ready. Only for the two of them, so that it can stay open
/// while the next app takes over the usual pipe.
pub struct Door {
    name: OsString,
    listener: Listener,
}

impl Door {
    pub async fn open(place: &Place) -> io::Result<Self> {
        let mut name = place.pipe.as_os_str().to_owned();
        name.push(format!("-next-{}", Uuid::now_v7().simple()));
        let listener = Listener::bind(name.as_ref()).await?;
        Ok(Self { name, listener })
    }
}

type Said = tokio::io::Lines<BufReader<ChildStdout>>;

/// Why the next app isn't there. In any case, it has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// It doesn't work, for this reason.
    Broken(String),
    /// Something else was in the way, for this reason.
    InTheWay(String),
    /// It has ended in an orderly way, such as when the user signs out of Windows.
    Closed,
}

/// The next app, for the one before it.
pub struct Next {
    child: Child,
    said: Said,
    talk: Talk,
}

impl Next {
    /// Starts the next app and waits until it's ready.
    pub async fn start(program: &Path, place: &Place, mut door: Door) -> Result<Self, Trouble> {
        let mut command = std::process::Command::new(program);
        command
            .arg(NEXT)
            .arg(&door.name)
            .env("SEPULKIT_FOLDER", &place.folder)
            .env("SEPULKIT_PIPE", &place.pipe)
            .env(LAUNCHED, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        platform::hide_window(&mut command);
        let broken = |problem: String| Trouble::Broken(problem);
        let mut command = Command::from(command);
        // If it only can't start at the moment, that says nothing about the version.
        let child = spawn_blocking(move || retry(|| command.spawn())).await;
        let child = child.unwrap_or_else(|error| Err(io::Error::other(error)));
        let mut child = child.map_err(|error| broken(format!("It doesn't start: {error}.")))?;
        let output = child.stdout.take();
        let output = output.ok_or_else(|| broken("It says nothing.".into()))?;
        let mut said = BufReader::new(output).lines();
        let start = async {
            tokio::select! {
                stream = door.listener.accept() => {
                    stream.map_err(|error| broken(format!("It can't be reached: {error}.")))
                }
                trouble = end_of(&mut child, &mut said) => Err(trouble),
            }
        };
        let started = patiently(LONGEST_START, start).await;
        match started.unwrap_or_else(|| Err(broken("It doesn't get ready.".into()))) {
            Ok(stream) => Ok(Self {
                child,
                said,
                talk: Talk::new(stream),
            }),
            Err(trouble) => {
                kill(&mut child).await;
                Err(trouble)
            }
        }
    }

    pub fn process(&self) -> Option<u32> {
        self.child.id()
    }

    /// Lets it take over. Returns when its window is painted. From then on, it waits for
    /// [`Self::finish`].
    pub async fn show(&mut self, legacy: &Legacy) -> Result<(), Trouble> {
        self.tell(legacy, PAINTED).await
    }

    /// Lets its window come to the front. Returns when it's there.
    pub async fn finish(&mut self, late: &Late) -> Result<(), Trouble> {
        self.tell(late, SHOWN).await
    }

    async fn tell(&mut self, what: &impl Serialize, answer: &str) -> Result<(), Trouble> {
        let words = serde_json::to_string(what);
        let words = words.map_err(|error| Trouble::Broken(error.to_string()))?;
        let done = async {
            self.talk.say(&words).await?;
            while let Some(words) = self.talk.hear().await? {
                if words == answer {
                    return Ok(());
                }
            }
            Err(io::Error::from(io::ErrorKind::UnexpectedEof))
        };
        match patiently(LONGEST_STEP, done).await {
            Some(Ok(())) => Ok(()),
            Some(Err(_)) => Err(self.end().await),
            None => {
                self.kill().await;
                Err(Trouble::Broken("It doesn't show anything.".into()))
            }
        }
    }

    /// Why it doesn't talk any more. It has ended, or it's about to. Whatever it still has to save
    /// can take a while on a busy computer.
    async fn end(&mut self) -> Trouble {
        let end = timeout(LONGEST_STEP, end_of(&mut self.child, &mut self.said)).await;
        if end.is_err() {
            self.kill().await;
        }
        end.unwrap_or_else(|_| Trouble::Broken("It doesn't answer any more.".into()))
    }

    /// Watches it for a while. Returns as soon as it's clear that it works, or that it doesn't.
    pub async fn watch(mut self) -> Result<(), String> {
        let start = Instant::now();
        while start.elapsed() < GUARD {
            let answer = async {
                self.talk.say(HELLO).await?;
                self.talk.hear().await
            };
            match patiently(LONGEST_ANSWER, answer).await {
                Some(Ok(Some(_))) => sleep(Duration::from_secs(1)).await,
                Some(_) => {
                    let end = end_of(&mut self.child, &mut self.said);
                    return match timeout(LONGEST_STEP, end).await {
                        Ok(Trouble::Broken(problem)) => Err(problem),
                        // The user has closed it. On a busy computer, it can take a while until
                        // all of it is gone.
                        _ => Ok(()),
                    };
                }
                None => {
                    self.kill().await;
                    return Err("It hangs.".into());
                }
            }
        }
        Ok(())
    }

    pub async fn kill(&mut self) {
        kill(&mut self.child).await;
    }
}

/// Returns when it has ended, so that it doesn't hold anything any more.
async fn kill(child: &mut Child) {
    let _ = child.start_kill();
    let _ = timeout(PATIENCE, child.wait()).await;
}

/// Waits for the end of an app, and finds out why it has ended.
async fn end_of(child: &mut Child, said: &mut Said) -> Trouble {
    let mut trouble = None;
    let mut take = |line: String| {
        let problem = line.strip_prefix(PROBLEM);
        let problem = problem.map(|it| Trouble::Broken(it.into()));
        let other = line.strip_prefix(IN_THE_WAY);
        let other = other.map(|it| Trouble::InTheWay(it.into()));
        trouble = problem.or(other).or(trouble.take());
    };
    let status = loop {
        tokio::select! {
            line = said.next_line() => match line {
                Ok(Some(line)) => take(line),
                _ => break child.wait().await,
            },
            status = child.wait() => {
                // A program that it has started may keep its output open.
                let moment = Duration::from_millis(100);
                while let Ok(Ok(Some(line))) = timeout(moment, said.next_line()).await {
                    take(line);
                }
                break status;
            }
        }
    };
    match (trouble, status) {
        (Some(trouble), _) => trouble,
        (None, Ok(status)) if status.success() => Trouble::Closed,
        (None, Ok(status)) => Trouble::Broken(format!("It has crashed: {status}.")),
        (None, Err(error)) => Trouble::Broken(format!("Nobody knows how it has ended: {error}.")),
    }
}

/// The app before this one, for the next.
pub struct Last(Talk);

impl Last {
    /// Tells the last app that this one is ready, and waits until it has saved everything and let
    /// go of the folder. `door` is what came with [`NEXT`].
    pub async fn visit(door: &Path) -> io::Result<(Self, Legacy)> {
        let mut talk = Talk::new(pipe::connect(door).await?);
        let legacy = talk.hear().await?;
        let legacy = legacy.ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok((Self(talk), serde_json::from_str(&legacy)?))
    }

    /// The window is painted. Returns what the user has done in the last one until now. From then
    /// on, that one ignores the user.
    pub async fn painted(&mut self) -> io::Result<Late> {
        self.0.say(PAINTED).await?;
        let late = self.0.hear().await?;
        let late = late.ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok(serde_json::from_str(&late)?)
    }

    /// The window is there, so the last one can go.
    pub async fn shown(&mut self) -> io::Result<()> {
        self.0.say(SHOWN).await
    }

    /// Answers for as long as the last app wants to know whether this one works. `is_alive` asks the
    /// thread of the window.
    pub async fn answer<F: Future<Output = bool>>(mut self, is_alive: impl Fn() -> F) {
        while let Ok(Some(_)) = self.0.hear().await {
            if !is_alive().await || self.0.say(HELLO).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn the_user_hears_about_each_version_once() {
        let mut heard = Heard::default();
        let mut hear = |running: &str, about: Option<&str>, last: Value| {
            let host = json!({
                "instance": Uuid::nil(), "version": "1", "process": 1, "trustedFolders": [],
                "signIn": { "state": "unknown" },
                "running": { "name": running, "about": about },
                "lastChange": last,
            });
            let host = serde_json::from_value(host).unwrap();
            // The window of the last version leaves it to the next one.
            let before = heard.clone();
            assert_eq!(news(&host, Some("last"), &mut heard), []);
            assert_eq!(heard, before);
            news(&host, Some(running), &mut heard)
        };
        let end = |id: u128, to: &str, problem: Option<&str>| {
            let id = Uuid::from_u128(id);
            json!({ "id": id, "from": "a", "to": to, "problem": problem, "at": 0 })
        };
        // It's the first window.
        assert_eq!(hear("a", None, end(1, "x", Some("It crashed."))), []);
        let new = [Notable::New("A clock".into())];
        assert_eq!(hear("b", Some("A clock"), json!(null)), new);
        assert_eq!(hear("b", Some("A clock"), end(2, "b", None)), []);
        let back = end(3, "c", Some("It crashed."));
        let failed = "Sepulkit is still the version a, and not c. It crashed.".to_owned();
        assert_eq!(hear("a", None, back.clone()), [Notable::Failed(failed)]);
        assert_eq!(hear("a", None, back), []);
        let new = [Notable::New("It's the version d now.".into())];
        assert_eq!(hear("d", None, end(4, "d", None)), new);
        // The user hasn't wanted it after all, or not any more.
        let mut undone = end(5, "e", Some("The user has called it off."));
        undone["isWanted"] = true.into();
        assert_eq!(hear("d", None, undone.clone()), []);
        // They have looked at it, and gone back.
        assert_eq!(hear("e", Some("A calendar"), end(6, "e", None)).len(), 1);
        undone["id"] = json!(Uuid::from_u128(7));
        let again = [Notable::New("It's the version d again.".into())];
        assert_eq!(hear("d", Some("A clock"), undone), again);
        let again = [Notable::New("It's the version b again.".into())];
        assert_eq!(hear("b", Some("Bigger letters"), end(8, "b", None)), again);
        // It was fine at first, and they know that already.
        let mut late = end(8, "b", Some("It crashed."));
        late["wasFine"] = true.into();
        let failed = "The version b had trouble, so Sepulkit is a again. It crashed.".to_owned();
        assert_eq!(hear("a", None, late.clone()), [Notable::Failed(failed)]);
        assert_eq!(hear("a", None, late), []);
    }

    /// For example because a virus scanner wants to look at it first.
    #[cfg(windows)]
    #[tokio::test]
    async fn an_app_can_be_in_use_for_a_moment() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        // It only has to start. This one doesn't understand what it should do, and ends.
        let app = folder.path().join("app.exe");
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        fs::copy(windows.join("System32/hostname.exe"), &app).unwrap();
        let file = fs::OpenOptions::new().write(true).open(&app).unwrap();
        let door = Door::open(&place).await.unwrap();
        let start = tokio::spawn(async move { Next::start(&app, &place, door).await });
        sleep(Duration::from_millis(500)).await;
        drop(file);
        let Err(Trouble::Broken(problem)) = start.await.unwrap() else {
            panic!("it should have ended");
        };
        assert!(problem.starts_with("It has crashed"), "{problem}");
    }

    #[tokio::test]
    async fn the_two_apps_understand_each_other() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(folder.path()).unwrap();
        let mut listener = Listener::bind(&place.pipe).await.unwrap();
        let legacy = Legacy {
            window: 7,
            is_full_screen: true,
        };
        let sent = legacy.clone();
        let old = tokio::spawn(async move {
            let mut talk = Talk::new(listener.accept().await.unwrap());
            let sent = serde_json::to_string(&sent).unwrap();
            talk.say(&sent).await.unwrap();
            assert_eq!(talk.hear().await.unwrap().as_deref(), Some(PAINTED));
            talk.say("{}").await.unwrap();
            assert_eq!(talk.hear().await.unwrap().as_deref(), Some(SHOWN));
            talk.say(HELLO).await.unwrap();
            assert_eq!(talk.hear().await.unwrap().as_deref(), Some(HELLO));
            // A window that hangs doesn't say anything.
            talk.say(HELLO).await.unwrap();
            assert_eq!(talk.hear().await.unwrap(), None);
        });
        let (mut last, heard) = Last::visit(&place.pipe).await.unwrap();
        assert_eq!(heard, legacy);
        assert_eq!(last.painted().await.unwrap(), Late::default());
        last.shown().await.unwrap();
        let count = std::cell::Cell::new(0);
        last.answer(async || {
            count.set(count.get() + 1);
            count.get() == 1
        })
        .await;
        old.await.unwrap();
        // A newer version may say more, or less.
        let read = serde_json::from_str::<Legacy>(r#"{"window":1,"mood":"good"}"#);
        assert_eq!(read.unwrap().window, 1);
    }

    #[test]
    fn every_version_has_its_own_app() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::new(&folder.path().join("sepulkit")).unwrap();
        let versions = Versions::of(&place.folder);
        let first = versions.folder(&Version::named("first"));
        fs::create_dir_all(&first).unwrap();
        let app = program::path(&first, program::DESKTOP);
        fs::write(&app, "").unwrap();

        let ours = Versioned::new(place.clone(), &first);
        assert!(ours.is_installed());
        assert_eq!((&*ours.own.name, ours.app_of("first")), ("first", None));
        // A server has none, for example.
        assert_eq!(ours.app_of("second"), None);

        let build = folder.path().join("build");
        fs::create_dir(&build).unwrap();
        fs::write(program::path(&build, program::DESKTOP), "").unwrap();
        let build = Versioned::new(place, &build);
        assert!(!build.is_installed());
        assert_eq!(build.app_of("first"), Some(app));
        let app = program::path(Path::new(&build.own.name), program::DESKTOP);
        assert_eq!(ours.app_of(&build.own.name), Some(app));
        // Somebody may write it in another way.
        let same = folder.path().join("sepulkit/../build");
        assert_eq!(build.app_of(same.to_str().unwrap()), None);
    }
}
