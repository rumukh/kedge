//! The conversations that the user has opened lately stay on the phone. So they can read them in the
//! underground, also if Android has ended the app in the meantime.
//!
//! It's only what the host has said until then. As soon as it says more, that's what counts.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

use ahp_types::state::ChatState;
use jiff::{SignedDuration, Timestamp};
use sepulkit_desktop::{
    host::Host,
    key::{HostId, SessionKey},
    link::{Connector, Link},
};
use sepulkit_link::save;
use sepulkit_transcript::document::Document;
use serde::{Deserialize, Serialize};
use tokio::sync::{
    mpsc::{UnboundedSender, unbounded_channel},
    oneshot,
};

use super::{
    Core, blocking,
    ears::{Ear, last_seen},
    set_around,
};
use crate::{
    desk::Desk,
    message::{Alerts, Show},
    pictures,
};

/// So many of them stay.
const MOST: usize = 10;

/// None of them needs more space than this. A longer one is there without its first turns.
const LARGEST: usize = 4 * 1024 * 1024;

/// If the phone hasn't reached a device for so long, nothing of it stays here. A phone that's lost and
/// has no network can't hear that it's locked out.
const LONGEST_AWAY: SignedDuration = SignedDuration::from_hours(14 * 24);

/// Works with files, one thing after the other. Otherwise, something that was just being saved would be
/// back after the user has deleted it.
#[derive(Clone)]
pub(super) struct Files(UnboundedSender<Box<dyn FnOnce() + Send>>);

impl Files {
    pub fn new(connector: &Connector) -> Self {
        let (jobs, mut queue) = unbounded_channel();
        connector.spawn(async move {
            while let Some(job) = queue.recv().await {
                blocking(job).await;
            }
        });
        Self(jobs)
    }

    /// Does this when it's its turn, also if nobody waits for the result. `None` if it has crashed.
    pub fn give<T: Send + 'static, W: FnOnce() -> T + Send + 'static>(
        &self,
        work: W,
    ) -> impl Future<Output = Option<T>> + Send + use<T, W> {
        let (sender, done) = oneshot::channel();
        let _ = self.0.send(Box::new(move || drop(sender.send(work()))));
        async move { done.await.ok() }
    }
}

/// Where they are.
pub(super) struct Shelf {
    folder: PathBuf,
    files: Files,
}

#[derive(Serialize, Deserialize)]
struct Kept<Chat> {
    /// When the host has said this, in milliseconds since 1970.
    at: i64,
    chat: Chat,
}

impl Shelf {
    pub fn new(folder: PathBuf, files: Files) -> Self {
        Self { folder, files }
    }

    fn give(&self, job: impl FnOnce(&Path) -> io::Result<()> + Send + 'static) {
        let folder = self.folder.clone();
        drop(self.files.give(move || {
            if let Err(error) = job(&folder) {
                tracing::warn!("can't change which conversations stay here: {error}");
            }
        }));
    }

    fn keep(&self, session: &SessionKey, chat: ChatState, at: Timestamp) {
        let (name, at) = (name(session), at.as_millisecond());
        self.give(move |folder| write(folder, &name, &Kept { at, chat }));
    }

    /// Whether there's a conversation of this host. Blocks for a moment.
    fn has(&self, host: &HostId) -> bool {
        let start = format!("{}.", host.file_name());
        list(&self.folder).is_ok_and(|files| files.iter().any(|(name, _)| name.starts_with(&start)))
    }

    pub fn remove(&self, session: &SessionKey) {
        let name = name(session);
        self.give(move |folder| {
            let file = folder.join(name);
            // If the app was ended while it wrote this one, the new version may still be there.
            remove(&file.with_extension("new"))?;
            remove(&file)
        });
    }

    /// Of this host, only these sessions still exist. Whatever else is there about it goes, too.
    pub fn keep_only(&self, host: &HostId, sessions: Vec<SessionKey>) {
        let start = format!("{}.", host.file_name());
        self.give(move |folder| {
            let mut files = list(folder)?;
            files.retain(|(name, _)| name.starts_with(&start));
            if files.is_empty() {
                return Ok(());
            }
            let known: HashSet<String> = sessions.iter().map(name).collect();
            files.retain(|(name, _)| !known.contains(name));
            files.iter().try_for_each(|(_, file)| remove(file))
        });
    }
}

fn name(session: &SessionKey) -> String {
    format!("{}.json", session.file_name())
}

/// All files, and what they're called.
fn list(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let files = match fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        files => files?,
    };
    let mut all = Vec::new();
    for file in files {
        let file = file?;
        let name = file.file_name().into_string().unwrap_or_default();
        all.push((name, file.path()));
    }
    Ok(all)
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn write(folder: &Path, name: &str, kept: &Kept<ChatState>) -> io::Result<()> {
    let Some(json) = pack(kept, LARGEST)? else {
        return Ok(());
    };
    fs::create_dir_all(folder)?;
    save::replace(&folder.join(name), &json)?;
    let files = list(folder)?.into_iter().map(|(_, file)| {
        let changed = fs::metadata(&file)?.modified()?;
        Ok((changed, file))
    });
    let mut files = files.collect::<io::Result<Vec<_>>>()?;
    files.sort_unstable();
    let too_many = files.len().saturating_sub(MOST);
    files[..too_many]
        .iter()
        .try_for_each(|(_, file)| remove(file))
}

/// The newest turns that fit. `None` if there's none.
fn pack(kept: &Kept<ChatState>, largest: usize) -> serde_json::Result<Option<Vec<u8>>> {
    let json = serde_json::to_vec(kept)?;
    if json.len() <= largest {
        return Ok(Some(json));
    }
    let mut kept = Kept {
        at: kept.at,
        chat: kept.chat.clone(),
    };
    // Where the older ones are isn't true any more, but nobody can load them without the host. It only
    // says that there are some.
    kept.chat.turns_next_cursor.get_or_insert_default();
    loop {
        let turns = &mut kept.chat.turns;
        turns.drain(..turns.len().div_ceil(2));
        if turns.is_empty() {
            return Ok(None);
        }
        let json = serde_json::to_vec(&kept)?;
        if json.len() <= largest {
            return Ok(Some(json));
        }
    }
}

fn read(file: &Path) -> Option<Kept<ChatState>> {
    if !pictures::use_again(file) {
        return None;
    }
    serde_json::from_slice(&fs::read(file).ok()?)
        .inspect_err(|error| tracing::warn!("a conversation is damaged: {error}"))
        .ok()
}

/// Deletes what doesn't belong to one of these hosts. Returns how many files that were. Blocks.
fn keep_hosts(folder: &Path, hosts: &[HostId]) -> io::Result<usize> {
    let is_known = |name: &str| {
        let mut hosts = hosts.iter();
        hosts.any(|host| {
            name.strip_prefix(&host.file_name())
                .is_some_and(|rest| rest.starts_with('.'))
        })
    };
    let mut files = list(folder)?;
    files.retain(|(name, _)| !is_known(name));
    files.iter().try_for_each(|(_, file)| remove(file))?;
    Ok(files.len())
}

/// Whether nothing from this device stays here, because the phone hasn't reached it for too long.
pub(super) fn is_forgotten(host: &Host, ear: Option<&Ear>) -> bool {
    let is_there = host.is_connected() || ear.is_some_and(|ear| ear.alerts() == Alerts::On);
    let oldest = Timestamp::now() - LONGEST_AWAY;
    !is_there && last_seen(host, ear).is_some_and(|seen| seen < oldest)
}

/// Why nothing from a device stays here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    /// The user doesn't want anything from it any more.
    Forgotten,
    /// It doesn't let this phone in any more, maybe because that's lost.
    LockedOut,
    /// The phone hasn't reached it for [too long](LONGEST_AWAY), so it may be lost, too.
    TooLong,
}

impl Reason {
    /// What has to go besides the conversations, see [`Core::memory`]. The list of sessions is the last one:
    /// as long as it's there, all of this can happen once more.
    fn kinds(self) -> &'static [&'static str] {
        match self {
            Self::Forgotten => &["heard", "locked", "devices"],
            Self::LockedOut => &["heard", "devices"],
            // What the user has heard of doesn't say more than when that was. Without it, nothing would ring
            // that waits for them once the device is back.
            Self::TooLong => &["devices"],
        }
    }
}

impl Core {
    /// This device doesn't let the phone in any more. If it doesn't let anybody else in either, it doesn't
    /// even answer from now on. So this has to be on the disk.
    pub(super) fn lock_out(&mut self, id: &HostId) {
        if self.locked_out.insert(id.clone()) {
            let path = self.memory(id, "locked");
            self.do_with_files(move || {
                fs::create_dir_all(path.parent().unwrap_or(&path))?;
                save::replace(&path, b"{}")
            });
            self.hosts_news.note();
            self.list_news.note();
            // After two weeks, a bit more has stayed.
            self.emptied.remove(id);
        }
        self.empty(id, Reason::LockedOut);
    }

    /// The two talk to each other, so what's from there can be here again.
    pub(super) fn let_in(&mut self, id: &HostId) {
        self.emptied.remove(id);
        if self.locked_out.remove(id) {
            let path = self.memory(id, "locked");
            self.do_with_files(move || remove(&path));
            self.hosts_news.note();
            self.list_news.note();
        }
    }

    /// Finds out which devices haven't let the phone in the last time. Blocks for a moment.
    pub(super) fn find_locked_out(&mut self) {
        let hosts = self.hosts.iter().map(|host| &host.id);
        let locked_out = hosts.filter(|id| self.memory(id, "locked").exists());
        self.locked_out = locked_out.cloned().collect();
    }

    fn do_with_files(&self, work: impl FnOnce() -> io::Result<()> + Send + 'static) {
        drop(self.files.give(move || {
            if let Err(error) = work() {
                tracing::warn!("can't change what stays here from a device: {error}");
            }
        }));
    }

    /// Whether there's still something from this device that has to go. Blocks for a moment.
    fn has_something_of(&self, host: &Host, reason: Reason) -> bool {
        let is_there = |kind: &&str| self.memory(&host.id, kind).exists();
        reason.kinds().iter().any(is_there)
            || self.shelf.has(&host.id)
            || host.sessions.iter().next().is_some()
            || self.talks.iter().any(|talk| talk.key.host == host.id)
    }

    /// Nothing that's from this device stays here until the two talk to each other again.
    fn empty(&mut self, id: &HostId, reason: Reason) {
        let Some(host) = self.host(id) else { return };
        let (link, seen) = (host.link.clone(), last_seen(host, self.ear(id)));
        // Android starts the app every quarter of an hour, and mostly, all of this is done already.
        let is_empty = !self.has_something_of(host, reason);
        if !self.emptied.insert(id.clone()) || is_empty {
            return;
        }
        let rest = self.clear_out(id, &link, reason);
        let id = id.clone();
        self.spawn(rest, move |core, ()| {
            // The user may have forgotten it in the meantime.
            let Some(place) = core.hosts.iter().position(|host| host.id == id) else {
                return;
            };
            if let Some(mut device) = core.hosts.remove(place).device {
                device.seen = device.seen.max(seen);
                core.connect(place, id, device);
            }
            core.hosts_news.note();
            core.list_news.note();
        });
    }

    /// Throws away everything that's from this device, also on the screen, and ends its connection. What
    /// the user has written stays. Once the result is ready, nothing is left on the disk either.
    pub(super) fn clear_out(
        &mut self,
        id: &HostId,
        link: &Link,
        reason: Reason,
    ) -> impl Future<Output = ()> + Send + use<> {
        self.forget_extensions(id);
        self.unsure
            .retain(|_, unsure| unsure.command.session.host != *id);
        self.panels.retain(|panel| panel.key.session.host != *id);
        self.talks.retain(|talk| talk.key.host != *id);
        self.mentions.forget(id);
        self.forget_ear(id);
        for desk in self.desks.iter_mut().filter(|it| it.session.host == *id) {
            desk.outbox.begin_again();
        }
        self.shelf.keep_only(id, Vec::new());
        self.forget_pictures();
        self.tell(Show::Forgotten { host: id.clone() });
        let end = link.end();
        let paths = reason.kinds().iter().map(|kind| self.memory(id, kind));
        let paths: Vec<PathBuf> = paths.collect();
        let files = self.files.clone();
        async move {
            // Until then, some of it can still be written once more.
            end.await;
            let work = move || paths.iter().try_for_each(|path| remove(path));
            let done = files.give(work).await;
            if let Some(Err(error)) = done {
                tracing::warn!("can't forget what's from a device: {error}");
            }
        }
    }

    /// If Android has ended the app while the user forgot a device, something of it can still be here.
    pub(super) fn forget_strangers(&mut self) {
        let hosts: Vec<HostId> = self.hosts.iter().map(|host| host.id.clone()).collect();
        let is_strange = |desk: &mut Desk| !hosts.contains(&desk.session.host);
        for desk in self.desks.extract_if(.., is_strange) {
            self.store.remove_draft(&desk.session, &desk.chat);
        }
        let kinds = ["talks", "devices", "heard", "locked"];
        let folders = kinds.map(|kind| self.store.folder().join(kind));
        let work = self.files.give(move || {
            let mut count = 0;
            for folder in folders {
                match keep_hosts(&folder, &hosts) {
                    Ok(files) => count += files,
                    Err(error) => tracing::warn!("can't tidy up {}: {error}", folder.display()),
                }
            }
            count
        });
        self.spawn(work, |core, count| {
            if count.is_some_and(|count| count > 0) {
                core.forget_pictures();
            }
        });
    }

    /// Empties the devices that the phone hasn't reached for too long, and those that don't let it in, if
    /// Android has ended the app before that was done. Blocks for a moment.
    pub(super) fn forget_old(&mut self) {
        let old = self.hosts.iter().filter_map(|host| {
            let reason = match self.locked_out.contains(&host.id) {
                true => Reason::LockedOut,
                false if is_forgotten(host, self.ear(&host.id)) => Reason::TooLong,
                false => return None,
            };
            Some((host.id.clone(), reason))
        });
        let old: Vec<(HostId, Reason)> = old.collect();
        old.iter().for_each(|(id, reason)| self.empty(id, *reason));
    }

    /// The user has left this conversation, so it's saved if there's something new in it.
    pub(super) fn keep(&mut self, session: &SessionKey) {
        if self.emptied.contains(&session.host) {
            return;
        }
        let since = self.ear(&session.host).and_then(|ear| ear.silent_since);
        let host = self.hosts.iter().find(|host| host.id == session.host);
        let talk = self.talks.iter_mut().find(|talk| talk.key == *session);
        let Some((host, talk)) = host.zip(talk) else {
            return;
        };
        let chat = host.chat(&talk.chat);
        let chat = chat.filter(|_| talk.is_main() && !talk.is_kept);
        if let Some(chat) = chat {
            let at = since.unwrap_or_else(Timestamp::now);
            self.shelf.keep(session, chat.clone(), at);
            talk.is_kept = true;
        }
    }

    pub(super) fn keep_all(&mut self) {
        let sessions: Vec<_> = self.talks.iter().map(|talk| talk.key.clone()).collect();
        sessions.iter().for_each(|session| self.keep(session));
    }

    /// Shows what was in this conversation the last time, unless the host is faster.
    pub(super) fn remember(&self, session: &SessionKey) {
        let file = self.shelf.folder.join(name(session));
        let session = session.clone();
        let find = blocking(move || {
            let kept = read(&file)?;
            Some((Document::new(&kept.chat), kept))
        });
        self.spawn(find, move |core, found| {
            let host = core.hosts.iter().find(|host| host.id == session.host);
            let mut talks = core.talks.iter_mut();
            let talk = talks.find(|talk| talk.key == session && talk.is_main());
            let (Some(Some((document, kept))), Some((host, talk))) = (found, host.zip(talk)) else {
                return;
            };
            if talk.is_there() || talk.trouble.is_some() {
                return;
            }
            talk.arrived(Some(document), &kept.chat);
            (talk.is_kept, talk.since) = (true, Some(kept.at));
            set_around(talk, host);
            talk.about.note();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use sepulkit_desktop::link::Engine;
    use serde_json::json;

    use super::*;

    fn chat(turns: u32) -> ChatState {
        let turns = (1..=turns).map(|number| {
            json!({
                "id": number.to_string(), "state": "complete", "responseParts": [],
                "message": { "text": "x".repeat(1000), "origin": { "kind": "user" } },
            })
        });
        let turns: Vec<_> = turns.collect();
        serde_json::from_value(json!({
            "resource": "ahp-chat:/a", "title": "Chat", "status": 1,
            "modifiedAt": "2026-06-10T12:00:00Z", "turns": turns,
        }))
        .unwrap()
    }

    #[test]
    fn nothing_stays_of_a_device_that_nobody_knows() {
        let folder = tempfile::tempdir().unwrap();
        let hosts = [HostId::here()];
        let known = format!("{}.json", hosts[0].file_name());
        for name in [
            known.as_str(),
            "here.a.json",
            "hereafter.json",
            "gone.a.json",
            "gone.a.new",
        ] {
            fs::write(folder.path().join(name), "{}").unwrap();
        }
        assert_eq!(keep_hosts(folder.path(), &hosts).unwrap(), 3);
        let mut left = list(folder.path()).unwrap();
        left.sort();
        let left: Vec<_> = left.into_iter().map(|(name, _)| name).collect();
        assert_eq!(left, ["here.a.json".to_owned(), known]);
        keep_hosts(&folder.path().join("none"), &hosts).unwrap();
    }

    #[test]
    fn a_long_conversation_stays_without_its_first_turns() {
        let turns = |turns: u32, largest: usize| {
            let kept = Kept {
                at: 1,
                chat: chat(turns),
            };
            let json = pack(&kept, largest).unwrap()?;
            assert!(json.len() <= largest);
            let kept: Kept<ChatState> = serde_json::from_slice(&json).unwrap();
            let ids: Vec<_> = kept.chat.turns.into_iter().map(|turn| turn.id).collect();
            Some((ids, kept.chat.turns_next_cursor.is_some()))
        };
        let ids = |ids: &[&str]| ids.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(turns(3, 10_000), Some((ids(&["1", "2", "3"]), false)));
        assert_eq!(turns(8, 4_000), Some((ids(&["7", "8"]), true)));
        assert_eq!(turns(1, 500), None);
    }

    /// Waits for everything that was given to it until now.
    async fn all_done(shelf: &Shelf) {
        let (sender, done) = oneshot::channel();
        shelf.give(move |_| {
            let _ = sender.send(());
            Ok(())
        });
        done.await.unwrap();
    }

    #[tokio::test]
    async fn nothing_is_left_of_what_should_be_gone() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("talks");
        fs::create_dir(&folder).unwrap();
        let engine = Engine::start().unwrap();
        let shelf = Shelf::new(folder.clone(), Files::new(&engine.connector()));
        let host = HostId::nobody();
        let session = |id: &str| SessionKey::new(&host, &format!("ahp-session:/{id}"));
        for id in ["a", "b", "c"] {
            shelf.keep(&session(id), chat(1), Timestamp::now());
        }
        shelf.remove(&session("a"));
        shelf.keep_only(&host, vec![session("a"), session("b")]);
        // Another computer has nothing to do with it.
        shelf.keep_only(&HostId::here(), Vec::new());
        all_done(&shelf).await;
        let names = || {
            let files = list(&folder).unwrap().into_iter();
            files.map(|(name, _)| name).collect::<Vec<_>>()
        };
        assert_eq!(names(), [name(&session("b"))]);

        // The app was ended while it wrote them.
        for id in ["b", "c"] {
            let file = folder.join(name(&session(id))).with_extension("new");
            fs::write(file, "{").unwrap();
        }
        shelf.remove(&session("b"));
        shelf.keep_only(&host, vec![session("c")]);
        all_done(&shelf).await;
        assert_eq!(names(), [""; 0]);
        // It waits for a moment, and a test isn't allowed to do that here.
        std::thread::spawn(move || engine.stop()).join().unwrap();
    }

    #[test]
    fn only_the_last_ones_stay() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("talks");
        for number in 0..MOST + 3 {
            let kept = Kept {
                at: 1,
                chat: chat(1),
            };
            let name = format!("a.{number}.json");
            write(&folder, &name, &kept).unwrap();
            // Some disks only know the time in steps.
            let file = fs::File::options().write(true).open(folder.join(name));
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1 + number as u64);
            file.unwrap().set_modified(time).unwrap();
        }
        let mut names: Vec<_> = list(&folder).unwrap().into_iter().map(|it| it.0).collect();
        names.sort_unstable();
        assert_eq!(names.len(), MOST);
        assert!(!names.contains(&"a.2.json".into()) && names.contains(&"a.3.json".into()));
    }
}
