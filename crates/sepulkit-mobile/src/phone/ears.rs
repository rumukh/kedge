//! What the phone does while nobody looks at it, and how it says that somebody is needed.
//!
//! Two connections lead to each device. The one for the screen knows everything that happens there,
//! so it would keep the phone awake. It rests unless somebody looks at the app, or something has to
//! get to the device. The other one is a [`Watcher`]: it only hears what needs the user, and it's
//! silent the rest of the time.

use std::{
    collections::HashMap,
    fs, io, mem,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use ahp_types::common::Uri;
use jiff::{SignedDuration, Timestamp};
use sepulkit_desktop::{
    host::{self, Host},
    key::{HostId, SessionKey},
    link::Connection,
};
use sepulkit_link::{
    attention::{Attention, Need, NeedKind},
    client::{Watched, Watcher, WatcherState},
    remote::reach::Way,
    save,
};
use sepulkit_transcript::{safe, want::Want};
use tokio::time::sleep;

use super::{Core, Event, NAME};
use crate::{
    bell::{self, Eyes, Heard, News},
    message::{Alerts, Notice, NoticeKind, Show},
};

/// Whoever leaves the app is often back after a moment. Until then, everything stays as it is.
const GRACE: Duration = Duration::from_secs(5);

/// So long, the phone stays awake for something that has to get to a device. After that, it waits for
/// the next time.
const LONGEST_WORK: Duration = Duration::from_secs(60);

/// If nobody touches the phone for so long, they may not be there any more. Only the screen is still
/// on.
const STILL_THERE: Duration = Duration::from_secs(60);

/// When a device was there is written down this often. It only counts after weeks.
const OFTEN_ENOUGH: SignedDuration = SignedDuration::from_hours(24);

/// If an answer takes longer than this, the user should hear that the question is still open.
const LONGEST_ANSWER: Duration = Duration::from_secs(60);

/// What the phone hears from a device.
pub(super) struct Ear {
    pub host: HostId,
    /// Which connection for the screen belongs to it.
    pub number: u64,
    watch: Option<Watch>,
    /// When the device has said something for the last time to the one that listens.
    seen: Option<Timestamp>,
    /// The same for the connection for the screen, if that's lost. What the phone knows of its conversations
    /// is from then.
    pub silent_since: Option<Timestamp>,
    /// When that was written down for the last time.
    noted: Timestamp,
    heard: Heard,
    /// Where that's saved.
    path: PathBuf,
    is_saving: bool,
    /// Something has changed since then.
    is_unsaved: bool,
    /// The sessions with an answer that's on its way, and since when.
    answers: HashMap<Uri, Instant>,
    /// So much is on its way there that the user wants, besides prompts.
    work: usize,
    /// The connection for the screen rests.
    rests: bool,
}

/// A [`Watcher`], and what it has said last.
struct Watch {
    watcher: Watcher,
    /// What an older one says doesn't count any more.
    number: u64,
    state: WatcherState,
    is_busy: bool,
    attention: Option<Attention>,
    /// It has said everything that needs the user at least once.
    is_complete: bool,
}

impl Ear {
    /// The number is that of the connection for the screen, and `rests` says whether it does.
    pub fn new(host: HostId, number: u64, path: PathBuf, rests: bool) -> Self {
        Self {
            heard: read(&path).unwrap_or_default(),
            host,
            number,
            watch: None,
            seen: None,
            silent_since: None,
            noted: Timestamp::now(),
            path,
            is_saving: false,
            is_unsaved: false,
            answers: HashMap::new(),
            work: 0,
            rests,
        }
    }

    pub fn alerts(&self) -> Alerts {
        match self.watch.as_ref().map(|watch| &watch.state) {
            None => Alerts::Off,
            Some(WatcherState::Looking) => Alerts::Looking,
            Some(WatcherState::Connected) => Alerts::On,
            Some(WatcherState::Away(_)) => Alerts::Away,
            Some(WatcherState::LockedOut) => Alerts::LockedOut,
            Some(WatcherState::TooOld) => Alerts::TooOld,
        }
    }

    /// The device can be reached now, or maybe it can.
    pub fn look_again(&self) {
        if let Some(watch) = &self.watch {
            watch.watcher.look_again();
        }
    }

    fn is_busy(&self) -> bool {
        self.is_saving || self.watch.as_ref().is_some_and(|watch| watch.is_busy)
    }
}

fn read(path: &Path) -> Option<Heard> {
    let json = fs::read(path).ok()?;
    serde_json::from_slice(&json)
        .inspect_err(|error| tracing::warn!("{} is damaged: {error}", path.display()))
        .ok()
}

impl Core {
    /// The connection for the screen is lost, or there's one again.
    pub(super) fn note_silence(&mut self, id: &HostId) {
        let connection = self.host(id).map(|host| host.connection.clone());
        let Some(ear) = self.ear_mut(id) else { return };
        match connection {
            Some(Connection::Lost { since }) => ear.silent_since = Some(since),
            Some(Connection::Connected { .. }) => ear.silent_since = None,
            // It was lost before that.
            _ => {}
        }
    }
}

/// When this device was there for the last time, over whichever connection.
pub(super) fn last_seen(host: &Host, ear: Option<&Ear>) -> Option<Timestamp> {
    let seen = host.device.as_ref().and_then(|device| device.seen);
    seen.max(ear.and_then(|ear| ear.seen))
}

impl Core {
    pub(super) fn ear(&self, id: &HostId) -> Option<&Ear> {
        self.ears.iter().find(|ear| ear.host == *id)
    }

    fn ear_mut(&mut self, id: &HostId) -> Option<&mut Ear> {
        self.ears.iter_mut().find(|ear| ear.host == *id)
    }

    /// Whether somebody looks at the app, or has done that a moment ago.
    pub(super) fn is_here(&self, now: Instant) -> bool {
        self.is_visible || self.leaves.is_some_and(|end| now < end)
    }

    /// Whether they really look at it, as far as a phone can know that.
    fn is_attentive(&self, now: Instant) -> bool {
        let is_near = |touched: Instant| now < touched + STILL_THERE;
        self.is_in_front && self.touched.is_some_and(is_near)
    }

    /// Decides which connections somebody needs at the moment. Returns when that's different, if
    /// nothing else happens.
    pub(super) fn rest(&mut self, now: Instant) -> Option<Instant> {
        let is_here = self.is_here(now);
        let can_work = self.works.is_some_and(|end| now < end);
        let listens = is_here || self.listens;
        for index in 0..self.ears.len() {
            if self.ears[index].watch.is_some() != listens {
                self.listen(index, listens);
            }
            let ear = &mut self.ears[index];
            let desks = self.desks.iter();
            let desks = desks.filter(|desk| desk.session.host == ear.host);
            let mut prompts = desks.flat_map(|desk| desk.outbox.iter());
            let mut panels = self.panels.iter();
            let has_work = ear.work > 0
                || prompts.any(|prompt| !prompt.is_stuck)
                || panels.any(|it| it.key.session.host == ear.host && it.is_waiting());
            // If the device isn't there, looking for it once is enough.
            let works = can_work && has_work && ear.alerts() == Alerts::On;
            let rests = !is_here && !works;
            if ear.rests != rests {
                tracing::info!("the connection for looking at a device rests: {rests}");
                ear.rests = rests;
                let host = self.hosts.iter().find(|host| host.id == ear.host);
                if let Some(host) = host {
                    host.link.pause(rests);
                }
            }
        }
        let ends = [self.leaves, self.works].into_iter().flatten();
        ends.filter(|end| *end > now).min()
    }

    /// Says whether the phone has to stay awake. If not, there's nothing left that Kotlin should
    /// hear.
    pub(super) fn tell_awake(&mut self, now: Instant) {
        let mut ears = self.ears.iter();
        let is_open = ears.any(|ear| !ear.rests) || self.hosts.iter().any(Host::is_connected);
        let is_awake = self.checks > 0
            || self.ears.iter().any(Ear::is_busy)
            || is_open && !self.is_visible
            || self.is_awake && self.hosts_news.due(now).is_some();
        if self.is_awake != is_awake {
            self.is_awake = is_awake;
            self.tell(Show::Awake {
                is_needed: is_awake,
            });
        }
        if !is_awake && mem::take(&mut self.has_checked) {
            self.tell(Show::Checked);
        }
    }

    /// Starts to listen to a device, or stops that.
    fn listen(&mut self, index: usize, is_on: bool) {
        self.hosts_news.note();
        let ear = &mut self.ears[index];
        ear.watch = None;
        let Some(device) = ear.host.device().filter(|_| is_on) else {
            return;
        };
        self.connections += 1;
        let number = self.connections;
        let folder = self.start.folder.clone();
        let version = self.start.version.clone();
        let (watcher, mut news) = Watcher::start(Way { folder, device }, NAME.into(), version);
        ear.watch = Some(Watch {
            watcher,
            number,
            state: WatcherState::Looking,
            is_busy: true,
            attention: None,
            is_complete: false,
        });
        let (events, id) = (self.events.clone(), ear.host.clone());
        self.connector.spawn(async move {
            while let Some(news) = news.recv().await {
                let event = Event::Watched(id.clone(), number, news);
                if events.send(event).is_err() {
                    return;
                }
            }
        });
    }

    pub(super) fn hear_watched(&mut self, id: &HostId, number: u64, news: Watched) {
        let Some(ear) = self.ear_mut(id) else { return };
        let watch = ear.watch.as_mut();
        let Some(watch) = watch.filter(|watch| watch.number == number) else {
            return;
        };
        if let Watched::State(state) = &news {
            watch.state.clone_from(state);
        }
        // The end of a connection doesn't count. If the phone was asleep, it only hears of that hours later.
        if matches!(
            news,
            Watched::Attention(_) | Watched::State(WatcherState::Connected)
        ) {
            ear.seen = Some(Timestamp::now());
        }
        match news {
            Watched::Busy(is_busy) => watch.is_busy = is_busy,
            Watched::State(state) => {
                tracing::info!("listening to a device: {:?}", ear.alerts());
                self.hosts_news.note();
                match state {
                    WatcherState::Connected => self.let_in(id),
                    WatcherState::LockedOut => self.lock_out(id),
                    WatcherState::Away(_) => self.forget_old(),
                    WatcherState::Looking | WatcherState::TooOld => {}
                }
            }
            Watched::Attention(attention) => {
                watch.attention = Some(attention);
                self.ring(id);
            }
        }
    }

    /// The device can be reached, so the one that listens finds it, too.
    pub(super) fn listen_again(&self, id: &HostId) {
        let ears = self.ears.iter().filter(|ear| ear.host == *id);
        let deaf = ears.filter(|ear| !matches!(ear.alerts(), Alerts::On | Alerts::Looking));
        deaf.for_each(Ear::look_again);
    }

    /// This device has just answered. A connection only writes down when it begins and ends, and one that
    /// listens can be there for weeks. If the phone is off after that, it still has to know that it wasn't
    /// away for so long.
    fn note_seen(&mut self, id: &HostId) {
        let (now, known) = (Timestamp::now(), self.known.clone());
        let Some(ear) = self.ear_mut(id) else { return };
        ear.seen = Some(now);
        if let Some(device) = ear.host.device()
            && now.duration_since(ear.noted) > OFTEN_ENOUGH
        {
            ear.noted = now;
            known.later(move |known| known.note_seen(&device, SystemTime::now()));
        }
    }

    /// The phone has woken up, and it's only worth it if it finds out everything that it can.
    pub(super) fn check(&mut self) {
        self.forget_old();
        let now = Instant::now();
        self.works = Some(now + LONGEST_WORK);
        // It may have started for this, and then it doesn't listen yet.
        self.checks += 1;
        self.rest(now);
        let checks = self.ears.iter().filter_map(|ear| {
            let watch = ear.watch.as_ref()?;
            Some((ear.host.clone(), watch.watcher.check()))
        });
        let checks: Vec<_> = checks.collect();
        let work = async move {
            let mut there = Vec::new();
            for (id, check) in checks {
                if check.await {
                    there.push(id);
                }
            }
            there
        };
        self.spawn(work, |core, there| {
            core.checks -= 1;
            core.has_checked = true;
            there.iter().for_each(|id| core.note_seen(id));
            core.ring_all();
        });
    }

    // What the user does.

    pub(super) fn look(&mut self, is_visible: bool) {
        let now = Instant::now();
        self.is_visible = is_visible;
        if is_visible {
            self.leaves = None;
            self.forget_old();
            for host in self.hosts.iter_mut().filter(|host| !host.is_connected()) {
                // Its connection was only resting. Nobody has to see that.
                host.since = now;
                if let Some(ear) = self.ears.iter().find(|ear| ear.host == host.id) {
                    ear.look_again();
                }
            }
            self.look_again();
            self.hosts_news.note();
            self.list_news.note();
        } else {
            self.leaves = Some(now + GRACE);
            self.works = Some(now + LONGEST_WORK);
            self.keep_all();
        }
    }

    pub(super) fn come_to_front(&mut self, is_in_front: bool) {
        if self.is_in_front != is_in_front {
            // If somebody asks why their phone was silent, this helps.
            tracing::info!("the app is in front: {is_in_front}");
        }
        self.is_in_front = is_in_front;
        // It also comes when somebody has closed a menu.
        if is_in_front {
            self.touched = Some(Instant::now());
        }
        self.has_seen();
    }

    pub(super) fn touch(&mut self) {
        let now = Instant::now();
        let was_attentive = self.is_attentive(now);
        self.touched = Some(now);
        if !was_attentive {
            self.has_seen();
        }
    }

    /// They look at something else now, or there's something else to see.
    pub(super) fn has_seen(&mut self) {
        self.mark_open_as_read();
        self.ring_all();
    }

    /// The conversation that somebody looks at, if it's as new as its host. What a sub-agent has done doesn't say
    /// what's new in it.
    fn looks_at(&self) -> Option<SessionKey> {
        let looks = self.is_attentive(Instant::now());
        let key = self.at.as_ref().filter(|_| looks)?;
        let mut talks = self.talks.iter();
        let talk = talks.find(|talk| talk.key == *key && talk.is_open && talk.is_main())?;
        let host = self.host(&key.host).filter(|host| host.is_connected())?;
        let is_there = talk.trouble.is_some() || host.chat(&key.chat()).is_some();
        is_there.then(|| key.clone())
    }

    /// Somebody who looks at a conversation has seen what's new in it.
    fn mark_open_as_read(&mut self) {
        let Some(key) = self.looks_at() else { return };
        if self.talk(&key).is_none_or(|talk| talk.stays_new) {
            return;
        }
        let Some(host) = self.host_mut(&key.host) else {
            return;
        };
        let entry = host.sessions.get(&key.session);
        if entry.is_none_or(|entry| entry.is_read || entry.is_busy()) {
            return;
        }
        // Everything that follows from it is about the list. It isn't news for whoever has done it.
        host.mark_read(&key.session);
        self.list_news.note();
        self.tell_seen(&key.host);
    }

    /// Lets a host know what the user has seen there, unless they may only watch.
    pub(super) fn tell_seen(&mut self, id: &HostId) {
        let Some(host) = self.host_mut(id) else {
            return;
        };
        let link = host.link.clone();
        for session in host.take_seen() {
            let (link, id) = (link.clone(), id.clone());
            let mark = {
                let session = session.clone();
                async move { link.mark_read(&session, true).await }
            };
            self.begin(mark, move |core, done| {
                if let Err(problem) = done {
                    tracing::warn!("can't mark a session as read: {problem}");
                    // It may be that the user has just lost the right to do that.
                    if let Some(host) = core.host_mut(&id) {
                        host.keep_seen(session);
                    }
                }
            });
        }
    }

    // What the user should know.

    fn ring_all(&mut self) {
        let hosts: Vec<HostId> = self.ears.iter().map(|ear| ear.host.clone()).collect();
        hosts.iter().for_each(|host| self.ring(host));
    }

    /// Says what needs the user on a device, unless they know it already.
    fn ring(&mut self, id: &HostId) {
        let now = Instant::now();
        // Without a connection, what's on the screen can be older than this.
        let sees = self.is_attentive(now) && self.host(id).is_some_and(Host::is_connected);
        let looks_at = self.looks_at();
        let Some(ear) = self.ears.iter_mut().find(|ear| ear.host == *id) else {
            return;
        };
        let watch = ear.watch.as_mut();
        let Some((watch, attention)) = watch.and_then(|watch| {
            let attention = watch.attention.clone()?;
            Some((watch, attention))
        }) else {
            return;
        };
        // Whoever only wants to hear something while the app is open finds the rest in the list.
        let is_late = !self.listens && !watch.is_complete;
        watch.is_complete |= attention.is_complete;
        let answers = &ear.answers;
        let eyes = |need: &Need| {
            let is_it = |key: &SessionKey| key.host == *id && key.session == need.session;
            let is_in_list = sees && self.rows.iter().any(is_it);
            let is_there = is_late || is_in_list || looks_at.as_ref().is_some_and(is_it);
            match answers.get(&need.session) {
                Some(since) if is_there || now < *since + LONGEST_ANSWER => Eyes::Answered,
                _ if is_there => Eyes::There,
                _ => Eyes::Elsewhere,
            }
        };
        let before = ear.heard.clone();
        let news = ear.heard.take(&attention, eyes);
        let is_different = ear.heard != before;
        for news in news {
            match news {
                News::Shown { need, rings } => self.give_notice(id, &need, rings),
                News::Over(session) => self.end_notice(SessionKey::new(id, &session)),
            }
        }
        if is_different {
            self.save_heard(id);
        }
    }

    fn give_notice(&mut self, id: &HostId, need: &Need, rings: bool) {
        let place = self.host(id).and_then(Host::place).unwrap_or_default();
        let at = need.at.parse::<Timestamp>();
        let quiet = Notice {
            session: SessionKey::new(id, &need.session),
            kind: match need.kind {
                NeedKind::Asks => NoticeKind::Asks,
                NeedKind::Failed => NoticeKind::Failed,
                NeedKind::Done => NoticeKind::Done,
            },
            title: safe::line(&need.title),
            place: place.to_owned(),
            text: bell::words(need),
            at: at.unwrap_or_else(|_| Timestamp::now()).as_millisecond(),
            rings: false,
        };
        let known = self.notices.insert(quiet.session.clone(), quiet.clone());
        if rings || known.as_ref() != Some(&quiet) {
            // If somebody asks why their phone was silent, this helps.
            tracing::info!("a notification, {:?}. It rings: {rings}", quiet.kind);
            let notice = Notice { rings, ..quiet };
            self.tell(Show::Notice { notice });
        }
    }

    fn end_notice(&mut self, session: SessionKey) {
        self.notices.remove(&session);
        self.tell(Show::NoticeOver { session });
    }

    /// The user knows this now, or doesn't want to. Returns whether there was a notification.
    pub(super) fn put_away(&mut self, session: &SessionKey) -> bool {
        self.notices.remove(session);
        let ear = self.ear_mut(&session.host);
        let was_there = ear.is_some_and(|ear| ear.heard.put_away(&session.session));
        if was_there {
            self.save_heard(&session.host);
        }
        was_there
    }

    /// The user knows this now, so nothing has to say it any more.
    fn withdraw(&mut self, session: &SessionKey) {
        if self.put_away(session) {
            self.end_notice(session.clone());
        }
    }

    /// Something that the user wants is on its way to a device.
    pub(super) fn begin_work(&mut self, session: &SessionKey, want: &Want) {
        if is_answer(want) {
            self.withdraw(session);
        }
        let Some(ear) = self.ear_mut(&session.host) else {
            return;
        };
        ear.work += 1;
        if is_answer(want) {
            let now = Instant::now();
            ear.answers.insert(session.session.clone(), now);
            ear.heard.forget(&session.session);
            self.save_heard(&session.host);
            let id = session.host.clone();
            let end = LONGEST_ANSWER + Duration::from_millis(20);
            self.spawn(sleep(end), move |core, ()| core.ring(&id));
        }
    }

    /// It's there, or it can't get there.
    pub(super) fn end_work(&mut self, session: &SessionKey, want: &Want, is_done: bool) {
        let Some(ear) = self.ear_mut(&session.host) else {
            return;
        };
        ear.work = ear.work.saturating_sub(1);
        if is_answer(want) {
            ear.answers.remove(&session.session);
            let watch = ear.watch.as_ref().filter(|_| is_done);
            let attention = watch.and_then(|watch| watch.attention.as_ref());
            if attention.is_some_and(|it| ear.heard.settle(&session.session, want, it)) {
                self.end_notice(session.clone());
            }
            self.save_heard(&session.host);
            self.ring(&session.host);
        }
    }

    /// Saves what the user has heard of. While that happens, there may be something new.
    fn save_heard(&mut self, id: &HostId) {
        let Some(ear) = self.ear_mut(id) else { return };
        if ear.is_saving {
            ear.is_unsaved = true;
            return;
        }
        ear.is_saving = true;
        let (path, heard) = (ear.path.clone(), ear.heard.clone());
        let write = self.files.give(move || {
            fs::create_dir_all(path.parent().unwrap_or(&path))?;
            save::replace(&path, &serde_json::to_vec(&heard)?)
        });
        let id = id.clone();
        self.spawn(write, move |core, done: Option<io::Result<()>>| {
            if let Some(Err(error)) = done {
                tracing::warn!("can't save what the user has heard of: {error}");
            }
            let Some(ear) = core.ear_mut(&id) else { return };
            ear.is_saving = false;
            if mem::take(&mut ear.is_unsaved) {
                core.save_heard(&id);
            }
        });
    }

    /// Nobody listens to this device any more, and nothing that it has said counts.
    pub(super) fn forget_ear(&mut self, id: &HostId) {
        for ear in self.ears.extract_if(.., |ear| ear.host == *id) {
            for session in ear.heard.shown() {
                let session = SessionKey::new(id, session);
                self.notices.remove(&session);
                (self.show)(Show::NoticeOver { session });
            }
        }
    }

    /// Whether a device is there also depends on the time since something has happened.
    pub(super) fn look_again(&self) {
        let pause = host::PATIENCE + Duration::from_millis(20);
        self.spawn(sleep(pause), |core, ()| {
            core.hosts_news.note();
            core.list_news.note();
            for talk in &mut core.talks {
                talk.about.note();
            }
        });
    }
}

fn is_answer(want: &Want) -> bool {
    matches!(
        want,
        Want::Approve { .. } | Want::ApproveAll { .. } | Want::Deny { .. }
    )
}
