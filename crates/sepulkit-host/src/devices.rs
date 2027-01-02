//! The other devices that may connect to this host, and how a new one gets in.
//!
//! What counts is in the memory. A device that loses rights loses them there first, so that not even
//! a slow disk can keep it in. A device that gets rights only has them once they're saved.
//!
//! Whatever a device has asked for before that doesn't give it back what it has lost: requests that
//! are still waiting look once more whether the [`Asker`] may do this, and no code stays good. What
//! it has already set going has a [`GrantId`], and [`Devices::check`] says whether that still
//! counts, see [`take_back`](crate::take_back).

use std::{
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ahp_types::errors::ahp_error_codes::{NOT_FOUND, PERMISSION_DENIED};
use sepulkit_core::{id::GrantId, time::Timestamp};
use sepulkit_link::{
    devices::{DevicesState, Network, PairedDevice, Pairing, PairingCode, Rights},
    pipe::Traffic,
    remote::{
        address::Address,
        code::Code,
        key::{DeviceId, DeviceKey, PublicKey},
        known::free_among,
        pairing::{Introduction, Reply, own_name},
        tls::{Door, Purpose, Standing},
    },
    save,
    text::clean_name,
};
use serde::{Deserialize, Serialize};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, watch},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    hub::{Hub, tell_end},
    names,
    rpc::Fault,
    session::now,
    shared::AboutDevices,
};

/// In the host's folder.
const FILE: &str = "devices.json";

/// How long a code is good. The user only has to go from one device to the other.
const CODE_LIFETIME: Duration = Duration::from_secs(600);

/// How many requests a device can have under way, over all of its connections. If there are more, they
/// wait on their way here. Otherwise, one device could keep all threads busy, and nobody could lock
/// it out.
const MOST_REQUESTS: usize = 100;

/// So many of them can read a file at the same time. Each needs a few times as much memory as the
/// file has.
const MOST_READS: usize = 4;

/// Each program on a device needs one. The rest are leftovers of outages.
const MOST_CONNECTIONS: usize = 64;

/// A device tries to come back at once after it was locked out, unless the line is bad.
const LONGEST_FAREWELL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    name: String,
    key: PublicKey,
    rights: Rights,
    paired_at: Timestamp,
    /// The device from which somebody has allowed it. `None` if that was here.
    #[serde(default)]
    paired_by: Option<String>,
    #[serde(default)]
    paired_by_id: Option<DeviceId>,
    #[serde(default)]
    last_seen: Option<Timestamp>,
    #[serde(default)]
    address: Option<String>,
    /// See [`Saved::grant`]. Older lists don't have it.
    #[serde(default)]
    grant: Option<GrantId>,
}

impl Saved {
    /// Whatever the device sets going has this. When it loses rights, it gets another one. So what it
    /// has sent before never counts again, not even if it gets its rights back.
    fn grant(&self) -> GrantId {
        let first = || Uuid::new_v5(&Uuid::NAMESPACE_OID, self.key.id().as_str().as_bytes());
        self.grant.unwrap_or_else(|| GrantId(first()))
    }

    /// It may have been silent for long before anybody notices that nobody is there.
    fn was_here(&mut self, connection: &Connection) {
        let silence = connection.traffic.arrivals.last().elapsed();
        let seen = Timestamp(now().0.saturating_sub(silence.as_millis() as u64));
        self.last_seen = self.last_seen.max(Some(seen));
    }
}

struct Known {
    saved: Saved,
    /// Ends all of its connections.
    end: CancellationToken,
    connections: Vec<Connection>,
    share: Share,
}

/// What all connections of a device have together, so that it can't use up the host.
#[derive(Clone)]
pub struct Share {
    /// One for each request that's under way.
    pub requests: Arc<Semaphore>,
    /// One for each of them that reads a file at the moment.
    pub reads: Arc<Semaphore>,
    /// How many bytes it hasn't taken yet.
    pub waiting: Arc<AtomicUsize>,
}

impl Default for Share {
    fn default() -> Self {
        Self {
            requests: Arc::new(Semaphore::new(MOST_REQUESTS)),
            reads: Arc::new(Semaphore::new(MOST_READS)),
            waiting: Arc::default(),
        }
    }
}

struct Connection {
    number: Uuid,
    since: Timestamp,
    traffic: Traffic,
    end: CancellationToken,
    /// See [`Devices::rest`].
    rests: bool,
}

/// Somebody is pairing a device.
struct Waiting {
    shown: Pairing,
    /// What the device proves with the code. Somebody with an older code has another one.
    code: PublicKey,
    door: Door,
    paired_by: Option<(DeviceId, String)>,
    /// When the code isn't good any more, on both clocks. One of them may stand still while the
    /// computer sleeps, and somebody may set the other one.
    until: (Instant, Timestamp),
    /// The device that has used the code. It may ask again if it hasn't got the answer.
    used_by: Option<PublicKey>,
}

#[derive(Default)]
struct Inner {
    known: Vec<Known>,
    /// These are locked out, but the list on the disk still has them.
    leaving: Vec<PublicKey>,
    waiting: Option<Waiting>,
    /// Until when the host listens, even if there's no device left. Somebody who was just locked out
    /// comes back, and should hear why it doesn't work any more.
    farewell: Option<Instant>,
}

pub struct Devices {
    path: PathBuf,
    key: DeviceKey,
    inner: Mutex<Inner>,
    /// Held by whoever writes the list, or needs it to stay as it is until it's written. Nobody who
    /// only wants to know something waits for that.
    saving: Mutex<()>,
    /// Somebody is about to save the list as it will be then.
    will_save: AtomicBool,
    /// See [`Self::save_visits`].
    has_saved_visits: AtomicBool,
    pub shown: AboutDevices,
    /// Whether there's a device to wait for. If not, the host doesn't listen.
    pub wanted: watch::Sender<bool>,
    /// For what has to look at the disk.
    work: Handle,
    /// Fires when the host ends.
    stop: CancellationToken,
}

/// A device that's connected. It counts as such until this is dropped.
pub struct Visit {
    devices: Arc<Devices>,
    hub: Arc<Hub>,
    key: PublicKey,
    number: Uuid,
    pub name: String,
    pub rights: Rights,
    /// For [`Devices::check`].
    pub grant: GrantId,
    /// Fires when the device has other rights than these, or when the host ends.
    pub revoked: CancellationToken,
    /// Fires when the device may not go on like this.
    pub end: CancellationToken,
    pub share: Share,
}

impl Visit {
    pub fn device(&self) -> DeviceId {
        self.key.id()
    }

    pub fn asker(&self) -> Asker {
        Asker {
            end: self.end.clone(),
            device: Some((self.key.id(), self.name.clone())),
        }
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.devices.clone().leave(self);
    }
}

/// Who wants something that takes a while. What counts is what they may do when it happens, and not
/// when they've asked.
#[derive(Clone, Default)]
pub struct Asker {
    /// Never fires for somebody at this computer.
    end: CancellationToken,
    device: Option<(DeviceId, String)>,
}

impl Asker {
    /// Look at this with the lock that whoever locks a device out needs as well.
    fn check(&self) -> Result<(), Fault> {
        match self.end.is_cancelled() {
            true => Err(not_any_more()),
            false => Ok(()),
        }
    }
}

impl Devices {
    /// If the list is damaged, it's set aside, and no other device gets in. The error is for the
    /// user.
    pub fn open(folder: &Path, work: Handle, stop: CancellationToken) -> Result<Self, String> {
        let path = folder.join(FILE);
        let saved = match fs::read(&path) {
            Ok(text) => serde_json::from_slice::<Vec<Saved>>(&text).unwrap_or_else(|error| {
                tracing::error!(%error, "{FILE} is damaged, so no other device can connect");
                if let Err(error) = fs::rename(&path, path.with_extension("damaged.json")) {
                    tracing::warn!(%error, "couldn't set {FILE} aside");
                }
                Vec::new()
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("Can't read {}: {error}.", path.display())),
        };
        let key = DeviceKey::load(folder);
        let key = key.map_err(|error| format!("Can't read the key of this device: {error}."))?;
        let mut inner = Inner::default();
        for saved in saved {
            inner.add(saved, Share::default(), &stop);
        }
        let (wanted, _) = watch::channel(inner.wants_visitors());
        Ok(Self {
            path,
            key,
            shown: AboutDevices::new(inner.show(Network::default())),
            inner: Mutex::new(inner),
            saving: Mutex::new(()),
            will_save: AtomicBool::new(false),
            has_saved_visits: AtomicBool::new(false),
            wanted,
            work,
            stop,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn key(&self) -> &DeviceKey {
        &self.key
    }

    /// Whether this one may connect.
    pub fn standing(&self, key: &PublicKey) -> Standing {
        let inner = self.lock();
        if inner.known.iter().any(|it| it.saved.key == *key) {
            Standing::Welcome
        } else if inner.leaving.contains(key) {
            Standing::Leaving
        } else {
            Standing::Unknown
        }
    }

    /// Whether what somebody has sent with this still counts. `None` is the user of this computer.
    ///
    /// Whoever takes rights away looks for what was set going with them after that. So it's enough to
    /// look at this right before something starts.
    pub fn check(&self, grant: Option<GrantId>) -> Result<(), Fault> {
        let Some(grant) = grant else { return Ok(()) };
        let counts = |it: &Known| it.saved.rights == Rights::Full && it.saved.grant() == grant;
        match self.lock().known.iter().any(counts) {
            true => Ok(()),
            false => Err(not_any_more()),
        }
    }

    #[cfg(test)]
    fn is_known(&self, key: &PublicKey) -> bool {
        self.standing(key) == Standing::Welcome
    }

    /// Tells clients and the network what has changed. Several things may change at once, so
    /// everyone only looks when nobody else is telling.
    fn tell(&self, hub: &Hub) {
        self.shown.change(hub, |state| {
            let inner = self.lock();
            *state = inner.show(state.network.clone());
            let is_wanted = inner.wants_visitors();
            self.wanted.send_if_modified(|wanted| {
                let before = *wanted;
                *wanted = is_wanted;
                before != is_wanted
            });
        });
    }

    pub fn set_network(&self, hub: &Hub, network: Network) {
        self.shown.change(hub, |state| state.network = network);
    }

    /// The only one who writes the list. `guard` shows that nobody else does. Blocks.
    fn write(&self, list: &[Saved], _guard: &MutexGuard<'_, ()>) -> Result<(), Fault> {
        let text = serde_json::to_vec_pretty(list).map_err(io::Error::from);
        let saved = text.and_then(|text| save::replace(&self.path, &text));
        saved
            .map_err(|error| Fault::internal(format!("The change couldn't be saved: {error}.")))?;
        // Whoever was locked out in the meantime can still be in this list.
        let is_there = |key: &PublicKey| list.iter().any(|it| it.key == *key);
        self.lock().leaving.retain(is_there);
        Ok(())
    }

    fn saving(&self) -> MutexGuard<'_, ()> {
        self.saving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Saves the list as it is. Blocks.
    fn save(&self) -> Result<(), Fault> {
        let guard = self.saving();
        self.will_save.store(false, Ordering::Relaxed);
        let list = self.lock().list();
        self.write(&list, &guard)
    }

    // Visits.

    /// Where the devices were when they were here last.
    pub fn addresses(&self) -> Vec<IpAddr> {
        let inner = self.lock();
        let addresses = inner
            .known
            .iter()
            .filter_map(|it| it.saved.address.as_ref());
        addresses.filter_map(|it| it.parse().ok()).collect()
    }

    /// Lets a device in that has proved who it is. `None` if somebody has removed it just now.
    pub fn admit(
        self: &Arc<Self>,
        hub: &Arc<Hub>,
        key: PublicKey,
        address: &str,
        traffic: Traffic,
    ) -> Option<Visit> {
        let number = Uuid::now_v7();
        let visit = {
            let mut inner = self.lock();
            let known = inner.find(&key.id())?;
            known.make_room();
            let end = known.end.child_token();
            known.connections.push(Connection {
                number,
                since: now(),
                traffic,
                end: end.clone(),
                rests: false,
            });
            known.saved.last_seen = Some(now());
            known.saved.address = Some(address.to_owned());
            Visit {
                devices: self.clone(),
                hub: hub.clone(),
                key,
                number,
                name: known.saved.name.clone(),
                rights: known.saved.rights,
                grant: known.saved.grant(),
                revoked: known.end.clone(),
                end,
                share: known.share.clone(),
            }
        };
        self.tell(hub);
        Some(visit)
    }

    fn leave(self: Arc<Self>, visit: &Visit) {
        if let Some(known) = self.lock().find(&visit.key.id()) {
            let is_it = |it: &mut Connection| it.number == visit.number;
            for gone in known.connections.extract_if(.., is_it) {
                known.saved.was_here(&gone);
            }
        }
        self.tell(&visit.hub);
        // It's only for information, so it doesn't matter if this doesn't work. After an outage, many
        // connections end at once, and one time is enough.
        let is_over = self.has_saved_visits.load(Ordering::Relaxed);
        if !is_over && !self.will_save.swap(true, Ordering::Relaxed) {
            let work = self.work.clone();
            work.spawn_blocking(move || self.save());
        }
    }

    /// Saves who was here until now, because the host is about to end. Nobody does that any more when they
    /// leave: by then, everybody waits for the next host, and shouldn't have to wait for the disk, too. Blocks.
    pub fn save_visits(&self) {
        self.has_saved_visits.store(true, Ordering::Relaxed);
        let mut inner = self.lock();
        for known in &mut inner.known {
            for connection in &known.connections {
                known.saved.was_here(connection);
            }
        }
        let has_devices = !inner.known.is_empty();
        drop(inner);
        if has_devices {
            let _ = self.save();
        }
    }

    /// This connection stays although nothing comes from it for long, because its device sleeps. If
    /// the device is back, nobody is at the other end of the last one any more. So that one ends.
    pub fn rest(&self, visit: &Visit) {
        let mut inner = self.lock();
        let Some(known) = inner.find(&visit.key.id()) else {
            return;
        };
        for connection in &mut known.connections {
            if connection.number == visit.number {
                connection.rests = true;
            } else if connection.rests {
                connection.end.cancel();
            }
        }
    }

    // Pairing.

    /// Makes a code. The addresses in the result are still missing.
    pub fn start_pairing(
        &self,
        hub: &Hub,
        rights: Rights,
        asker: Asker,
    ) -> Result<PairingCode, Fault> {
        let failed = |error: io::Error| Fault::internal(format!("Can't make a code: {error}."));
        let code = Code::random().map_err(failed)?;
        let keys = code.keys().map_err(failed)?;
        let device = keys.device.public();
        let door = Door::new(&keys.host, Purpose::Pair, move |key| *key == device);
        let door = door.map_err(failed)?;
        let id = Uuid::now_v7().to_string();
        let until = (Instant::now() + CODE_LIFETIME, now() + CODE_LIFETIME);
        let expires_at = names::time(until.1);
        let waiting = Waiting {
            shown: Pairing {
                id: id.clone(),
                rights,
                expires_at: expires_at.clone(),
                used_by: None,
            },
            code: device,
            door,
            paired_by: asker.device.clone(),
            until,
            used_by: None,
        };
        {
            let inner = &mut *self.lock();
            asker.check()?;
            inner.waiting = Some(waiting);
        }
        self.tell(hub);
        Ok(PairingCode {
            id,
            code: code.to_string(),
            addresses: Vec::new(),
            expires_at,
        })
    }

    /// From now on, this code isn't good any more.
    pub fn stop_pairing(&self, hub: &Hub, id: &str) {
        self.lock().waiting.take_if(|it| it.shown.id == id);
        self.tell(hub);
    }

    /// Forgets what's over: a code that's too old, or somebody who was locked out a while ago.
    pub fn look_at_clock(&self, hub: &Hub) {
        let is_news = {
            let inner = &mut *self.lock();
            let code = inner.waiting.take_if(|waiting| !waiting.is_good());
            let farewell = inner.farewell.take_if(|until| *until <= Instant::now());
            code.is_some() || farewell.is_some()
        };
        if is_news {
            self.tell(hub);
        }
    }

    /// How to answer a device that wants to be paired. `None` if nobody waits for one.
    pub fn pairing_door(&self) -> Option<Door> {
        let inner = self.lock();
        let waiting = inner.waiting.as_ref().filter(|it| it.is_good());
        waiting.map(|waiting| waiting.door.clone())
    }

    /// A device says who it is. `code` is what it has proved with its code. Meanwhile, there may be
    /// another code, which is maybe for more than this one. If it was here before and could do more
    /// than now, this also returns what it has lost. Blocks.
    pub fn introduce(
        &self,
        hub: &Hub,
        code: PublicKey,
        introduction: &Introduction,
        address: &str,
        addresses: Vec<Address>,
    ) -> (Reply, Option<GrantId>) {
        let is_it = |waiting: &&mut Waiting| waiting.is_good() && waiting.code == code;
        let refused = |problem: String| (Reply::Refused(problem), None);
        let too_late = || {
            let problem = "This code isn't good any more. `sepulkit pair` makes a new one.";
            refused(problem.into())
        };
        let key = introduction.key;
        let guard = self.saving();
        let (list, new) = {
            let inner = &mut *self.lock();
            let Some(waiting) = inner.waiting.as_mut().filter(is_it) else {
                return too_late();
            };
            if *waiting.used_by.get_or_insert(key) != key {
                let problem = "Another device has already used this code. If you don't know which \
                               one that was, look at `sepulkit devices` over there.";
                return refused(problem.into());
            }
            let same = inner.known.iter().find(|it| it.saved.key == key);
            let same = same.filter(|it| it.saved.rights == waiting.shown.rights);
            let grant = same.map_or_else(GrantId::new, |it| it.saved.grant());
            let mut list = inner
                .known
                .iter()
                .map(|it| it.saved.clone())
                .collect::<Vec<_>>();
            list.retain(|it| it.key != key);
            let others = list.iter().map(|it| it.name.as_str());
            let (paired_by_id, paired_by) = waiting.paired_by.clone().unzip();
            let new = Saved {
                name: free_among(&clean_name(&introduction.name), others),
                key,
                rights: waiting.shown.rights,
                paired_at: now(),
                paired_by,
                paired_by_id,
                last_seen: None,
                address: Some(address.to_owned()),
                grant: Some(grant),
            };
            list.push(new.clone());
            (list, new)
        };
        if let Err(fault) = self.write(&list, &guard) {
            return refused(fault.message);
        }
        let rights = new.rights;
        let done = {
            let inner = &mut *self.lock();
            match inner.waiting.as_mut().filter(|it| it.code == code) {
                Some(waiting) => {
                    waiting.shown.used_by = Some(key.id());
                    // If it was here with other rights, it has to come back.
                    let before = inner.remove(&key.id());
                    let lost = before.as_ref().and_then(Known::full_grant);
                    let lost = lost.filter(|lost| *lost != new.grant());
                    let share = before.map(|before| before.share).unwrap_or_default();
                    inner.add(new, share, &self.stop);
                    Ok(lost)
                }
                None => Err(inner.list()),
            }
        };
        let lost = match done {
            Ok(lost) => lost,
            // While this was being saved, somebody has taken the code back, or has locked a device
            // out. So the disk has to say again what it said before.
            Err(list) => {
                if let Err(fault) = self.write(&list, &guard) {
                    tracing::error!("{}", fault.message);
                }
                return too_late();
            }
        };
        drop(guard);
        self.tell(hub);
        tracing::info!(device = %key.id(), address, ?rights, "a device was paired");
        let welcome = Reply::Welcome {
            name: own_name(),
            key: self.key.public(),
            rights,
            addresses,
        };
        (welcome, lost)
    }

    // Changes.

    /// Makes sure that a device can only watch from now on, whatever the disk does. Then
    /// [`Devices::change`] has to save it. Returns what it has lost, if it could do more before.
    pub fn limit(&self, hub: &Hub, id: &DeviceId) -> Result<Option<GrantId>, Fault> {
        let lost = {
            let inner = &mut *self.lock();
            let lost = inner.find(id).and_then(|known| known.full_grant());
            inner.set_rights(id, Rights::ViewOnly, &self.stop)?;
            inner.waiting = None;
            lost
        };
        self.tell(hub);
        Ok(lost)
    }

    /// Blocks.
    pub fn change(
        &self,
        hub: &Hub,
        id: &DeviceId,
        name: Option<&str>,
        rights: Option<Rights>,
        asker: &Asker,
    ) -> Result<(), Fault> {
        // Whoever takes rights away from themselves has lost them by now, see `limit`.
        let is_own = asker.device.as_ref().is_some_and(|(it, _)| it == id);
        let is_own_limit = is_own && rights == Some(Rights::ViewOnly);
        let check = || if is_own_limit { Ok(()) } else { asker.check() };
        let guard = self.saving();
        let mut list = {
            let inner = self.lock();
            check()?;
            inner.list()
        };
        let name = name.map(clean_name);
        let is_taken = |it: &Saved| {
            let name = name.as_ref().map(|name| name.to_lowercase());
            it.key.id() != *id && Some(it.name.to_lowercase()) == name
        };
        if list.iter().any(is_taken) {
            return Err(Fault::invalid("There's another device with this name."));
        }
        let changed = list.iter_mut().find(|it| it.key.id() == *id);
        let changed = changed.ok_or_else(no_device)?;
        changed.rights = rights.unwrap_or(changed.rights);
        if let Some(name) = &name {
            changed.name.clone_from(name);
        }
        self.write(&list, &guard)?;
        {
            let inner = &mut *self.lock();
            // If not, whoever has locked the asker out is waiting to save the list as it is.
            check()?;
            if let Some(rights) = rights {
                inner.set_rights(id, rights, &self.stop)?;
            }
            if let (Some(known), Some(name)) = (inner.find(id), name) {
                known.saved.name = name;
            }
        }
        drop(guard);
        self.tell(hub);
        Ok(())
    }

    /// Locks a device out, whatever the disk does. Then somebody has to [save](Devices::save_lockout)
    /// it. If it's gone already, that's fine. Returns what it has lost, if it could do more than
    /// watch.
    pub fn lock_out(&self, hub: &Hub, id: &DeviceId) -> Option<GrantId> {
        let lost = {
            let inner = &mut *self.lock();
            let removed = inner.remove(id);
            let lost = removed.as_ref().and_then(Known::full_grant);
            if let Some(removed) = removed {
                tracing::info!(device = %id, "a device was removed");
                inner.leaving.push(removed.saved.key);
                inner.farewell = Some(Instant::now() + LONGEST_FAREWELL);
            }
            inner.waiting = None;
            lost
        };
        self.tell(hub);
        lost
    }

    /// Blocks.
    pub fn save_lockout(&self) -> Result<(), Fault> {
        self.save().map_err(|fault| {
            let problem = "The device is locked out, but only until the host starts again.";
            Fault::internal(format!("{problem} {}", fault.message))
        })
    }
}

impl Waiting {
    fn is_good(&self) -> bool {
        self.until.0 > Instant::now() && self.until.1 > now()
    }
}

impl Known {
    /// `None` if it can only watch, because then it can't set anything going.
    fn full_grant(&self) -> Option<GrantId> {
        (self.saved.rights == Rights::Full).then(|| self.saved.grant())
    }

    /// If there are too many connections, the one goes that has been silent for longest. After an
    /// outage, there's nobody at the other end any more.
    fn make_room(&mut self) {
        while self.connections.len() >= MOST_CONNECTIONS {
            let connections = self.connections.iter().enumerate();
            let oldest = connections.min_by_key(|(_, it)| it.traffic.arrivals.last());
            let Some((at, _)) = oldest else { return };
            tell_end(None, "its device has too many of them", &self.saved.name);
            self.connections.swap_remove(at).end.cancel();
        }
    }
}

impl Inner {
    fn list(&self) -> Vec<Saved> {
        self.known.iter().map(|known| known.saved.clone()).collect()
    }

    fn find(&mut self, id: &DeviceId) -> Option<&mut Known> {
        self.known.iter_mut().find(|it| it.saved.key.id() == *id)
    }

    fn add(&mut self, saved: Saved, share: Share, stop: &CancellationToken) {
        self.leaving.retain(|key| *key != saved.key);
        self.known.push(Known {
            saved,
            end: stop.child_token(),
            connections: Vec::new(),
            share,
        });
    }

    fn remove(&mut self, id: &DeviceId) -> Option<Known> {
        let at = self.known.iter().position(|it| it.saved.key.id() == *id)?;
        let removed = self.known.remove(at);
        removed.end.cancel();
        Some(removed)
    }

    /// If they're others than before, the device has to come back with them.
    fn set_rights(
        &mut self,
        id: &DeviceId,
        rights: Rights,
        stop: &CancellationToken,
    ) -> Result<(), Fault> {
        let known = self.find(id).ok_or_else(no_device)?;
        if known.saved.rights != rights {
            // Not when it gets more, because the disk already has the one from before.
            if rights == Rights::ViewOnly {
                known.saved.grant = Some(GrantId::new());
            }
            known.saved.rights = rights;
            tracing::info!(device = %id, ?rights, "a device has other rights now");
            known.end.cancel();
            known.end = stop.child_token();
        }
        Ok(())
    }

    fn wants_visitors(&self) -> bool {
        !self.known.is_empty() || self.waiting.is_some() || self.farewell.is_some()
    }

    fn show(&self, network: Network) -> DevicesState {
        let devices = self.known.iter().map(|known| {
            let saved = &known.saved;
            let since = known.connections.iter().map(|it| it.since).min();
            PairedDevice {
                id: saved.key.id(),
                name: saved.name.clone(),
                rights: saved.rights,
                paired_at: names::time(saved.paired_at),
                paired_by: saved.paired_by.clone(),
                paired_by_id: saved.paired_by_id.clone(),
                connected_since: since.map(names::time),
                last_seen: saved.last_seen.map(names::time),
                address: saved.address.clone(),
            }
        });
        DevicesState {
            devices: devices.collect(),
            network,
            pairing: self.waiting.as_ref().map(|waiting| waiting.shown.clone()),
        }
    }
}

fn no_device() -> Fault {
    Fault::new(NOT_FOUND, "There's no such device any more.")
}

pub fn not_any_more() -> Fault {
    Fault::new(PERMISSION_DENIED, "This device may not do that any more.")
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    struct Place {
        folder: tempfile::TempDir,
        runtime: tokio::runtime::Runtime,
        hub: Arc<Hub>,
    }

    impl Place {
        fn new() -> Self {
            Self {
                folder: tempfile::tempdir().unwrap(),
                runtime: tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap(),
                hub: Arc::new(Hub::new(0, CancellationToken::new())),
            }
        }

        fn open(&self) -> Arc<Devices> {
            let work = self.runtime.handle().clone();
            let devices = Devices::open(self.folder.path(), work, CancellationToken::new());
            Arc::new(devices.unwrap())
        }

        /// With the code that's good at the moment.
        fn pair(&self, devices: &Devices, name: &str, key: PublicKey) -> Reply {
            let code = current_code(devices).unwrap_or(key);
            self.pair_with(devices, code, name, key)
        }

        fn pair_with(
            &self,
            devices: &Devices,
            code: PublicKey,
            name: &str,
            key: PublicKey,
        ) -> Reply {
            let introduction = Introduction {
                name: name.into(),
                key,
            };
            let introduced =
                devices.introduce(&self.hub, code, &introduction, "10.0.0.2", Vec::new());
            introduced.0
        }

        /// With a code that's just been made.
        fn pair_new(&self, devices: &Devices, name: &str, rights: Rights) -> PublicKey {
            let key = new_key();
            self.show_code(devices, rights);
            let reply = self.pair(devices, name, key);
            assert!(matches!(reply, Reply::Welcome { rights: got, .. } if got == rights));
            key
        }

        fn show_code(&self, devices: &Devices, rights: Rights) {
            let code = devices.start_pairing(&self.hub, rights, Asker::default());
            code.unwrap();
        }

        fn visit(&self, devices: &Arc<Devices>, key: PublicKey) -> Option<Visit> {
            devices.admit(&self.hub, key, "10.0.0.2", Traffic::default())
        }

        /// Like the connection of a client does it.
        fn remove(&self, devices: &Devices, key: PublicKey) -> Result<(), Fault> {
            devices.lock_out(&self.hub, &key.id());
            devices.save_lockout()
        }

        fn set(&self, devices: &Devices, key: PublicKey, rights: Rights, asker: &Asker) -> bool {
            let id = key.id();
            if rights == Rights::ViewOnly {
                devices.limit(&self.hub, &id).unwrap();
            }
            let changed = devices.change(&self.hub, &id, None, Some(rights), asker);
            changed.is_ok()
        }
    }

    fn current_code(devices: &Devices) -> Option<PublicKey> {
        devices.lock().waiting.as_ref().map(|it| it.code)
    }

    fn is_refused(reply: &Reply) -> bool {
        matches!(reply, Reply::Refused(_))
    }

    fn new_key() -> PublicKey {
        let folder = tempfile::tempdir().unwrap();
        DeviceKey::load(folder.path()).unwrap().public()
    }

    #[test]
    fn a_code_is_good_for_one_device() {
        let place = Place::new();
        let devices = place.open();
        let (laptop, phone) = (new_key(), new_key());
        assert!(!*devices.wanted.borrow());
        assert!(matches!(
            place.pair(&devices, "laptop", laptop),
            Reply::Refused(_)
        ));

        let tower = Asker {
            device: Some((new_key().id(), "tower".into())),
            ..Asker::default()
        };
        let code = devices.start_pairing(&place.hub, Rights::Full, tower);
        assert!(*devices.wanted.borrow());
        assert!(devices.pairing_door().is_some());
        let first = place.pair(&devices, "laptop", laptop);
        assert!(matches!(first, Reply::Welcome { .. }));
        // It hasn't got the answer, so it asks again. That gives it no more room than before.
        let visit = place.visit(&devices, laptop).unwrap();
        let _all = visit.share.requests.try_acquire_many(100).unwrap();
        assert_eq!(place.pair(&devices, "laptop", laptop), first);
        assert!(visit.end.is_cancelled());
        let visit = place.visit(&devices, laptop).unwrap();
        assert_eq!(visit.share.requests.available_permits(), 0);
        drop(visit);
        assert!(matches!(
            place.pair(&devices, "phone", phone),
            Reply::Refused(_)
        ));
        assert!(devices.is_known(&laptop) && !devices.is_known(&phone));

        let state = devices.shown.get();
        assert_eq!(state.devices.len(), 1);
        assert_eq!(state.devices[0].paired_by.as_deref(), Some("tower"));
        let pairing = state.pairing.unwrap();
        let code = code.unwrap();
        assert_eq!(
            (pairing.id, pairing.used_by),
            (code.id.clone(), Some(laptop.id()))
        );
        devices.stop_pairing(&place.hub, "another one");
        assert!(devices.pairing_door().is_some());
        devices.stop_pairing(&place.hub, &code.id);
        assert!(devices.pairing_door().is_none());

        // The next host knows it, too.
        assert!(place.open().is_known(&laptop));
        assert!(*place.open().wanted.borrow());
    }

    #[test]
    fn names_are_clean_and_nobody_else_has_them() {
        let place = Place::new();
        let devices = place.open();
        let first = place.pair_new(&devices, "laptop\u{202e}\n", Rights::Full);
        place.pair_new(&devices, "LAPTOP\u{202e}", Rights::Full);
        let names = || {
            let devices = devices.shown.get().devices;
            devices.into_iter().map(|it| it.name).collect::<Vec<_>>()
        };
        assert_eq!(names(), ["laptop\\u{202e}", "LAPTOP\\u{202e}-2"]);
        let anybody = Asker::default();
        let rename = |name| devices.change(&place.hub, &first.id(), Some(name), None, &anybody);
        assert!(rename("laptop\u{202e}-2").is_err());
        rename("  desk ").unwrap();
        assert_eq!(names()[0], "desk");
    }

    #[test]
    fn other_rights_count_at_once() {
        let place = Place::new();
        let devices = place.open();
        let laptop = place.pair_new(&devices, "laptop", Rights::Full);
        let visit = || place.visit(&devices, laptop);
        let anybody = Asker::default();
        let set = |rights| assert!(place.set(&devices, laptop, rights, &anybody));

        let first = visit().unwrap();
        assert!(devices.shown.get().devices[0].connected_since.is_some());
        set(Rights::Full);
        assert!(!first.end.is_cancelled(), "that's what it had");
        set(Rights::ViewOnly);
        assert!(first.end.is_cancelled());
        drop(first);
        assert!(devices.shown.get().devices[0].connected_since.is_none());
        let second = visit().unwrap();
        assert_eq!(second.rights, Rights::ViewOnly);
        assert_eq!(place.open().shown.get().devices[0].rights, Rights::ViewOnly);

        place.remove(&devices, laptop).unwrap();
        assert!(second.end.is_cancelled());
        assert!(visit().is_none() && !devices.is_known(&laptop));
        devices.look_at_clock(&place.hub);
        assert!(*devices.wanted.borrow(), "it should hear why it's out");
        devices.lock().farewell = Some(Instant::now());
        devices.look_at_clock(&place.hub);
        assert!(!*devices.wanted.borrow(), "there's nobody left to wait for");
        assert!(!place.open().is_known(&laptop));
        // For whoever hasn't got the answer.
        place.remove(&devices, laptop).unwrap();
    }

    /// What a device has set going has its grant.
    #[test]
    fn a_grant_that_was_taken_away_never_counts_again() {
        let place = Place::new();
        let devices = place.open();
        let [laptop, phone] =
            ["laptop", "phone"].map(|name| place.pair_new(&devices, name, Rights::Full));
        let grant_of = |key| place.visit(&devices, key).unwrap().grant;
        let counts = |devices: &Devices, grant| devices.check(Some(grant)).is_ok();
        let first = grant_of(laptop);
        assert!(counts(&devices, first) && first != grant_of(phone));
        assert!(devices.check(None).is_ok() && !counts(&devices, GrantId::new()));
        // Pairing it once more takes nothing away.
        let pair_again = |rights| {
            place.show_code(&devices, rights);
            let introduction = Introduction {
                name: "laptop".into(),
                key: laptop,
            };
            let code = current_code(&devices).unwrap();
            let hub = &place.hub;
            let (_, lost) = devices.introduce(hub, code, &introduction, "10.0.0.2", Vec::new());
            lost
        };
        assert_eq!(pair_again(Rights::Full), None);
        assert_eq!(grant_of(laptop), first);

        let nobody = Asker::default();
        assert!(place.set(&devices, laptop, Rights::ViewOnly, &nobody));
        assert!(!counts(&devices, first));
        assert!(place.set(&devices, laptop, Rights::Full, &nobody));
        let second = grant_of(laptop);
        for devices in [&devices, &place.open()] {
            assert!(counts(devices, second) && !counts(devices, first));
        }

        // The code can also be for less than what it could do before.
        assert_eq!(pair_again(Rights::ViewOnly), Some(second));
        assert!(!counts(&devices, second));

        place.remove(&devices, laptop).unwrap();
        assert_eq!(pair_again(Rights::Full), None);
        let third = grant_of(laptop);
        assert!(counts(&devices, third) && ![first, second].contains(&third));

        // Earlier versions didn't write it down.
        let list = fs::read(&devices.path).unwrap();
        let mut list: Vec<serde_json::Value> = serde_json::from_slice(&list).unwrap();
        for saved in &mut list {
            assert!(saved.as_object_mut().unwrap().remove("grant").is_some());
        }
        let list = serde_json::to_vec(&list).unwrap();
        let grants = || {
            // In the old place, this list could still be replaced in the background.
            let place = Place::new();
            fs::write(place.folder.path().join(FILE), &list).unwrap();
            let devices = place.open();
            [laptop, phone].map(|key| place.visit(&devices, key).unwrap().grant)
        };
        assert_eq!(grants(), grants());
        assert_ne!(grants()[0], grants()[1]);
    }

    /// Whoever has lost something doesn't get it back with what they've asked for before.
    #[test]
    fn nothing_from_before_a_lockout_counts_after_it() {
        let place = Place::new();
        let devices = place.open();
        let lost = place.pair_new(&devices, "laptop", Rights::Full);
        for rights in [Some(Rights::ViewOnly), None] {
            let visit = place.visit(&devices, lost).unwrap();
            // It has its own code from pairing, and it has asked for another one.
            let old = current_code(&devices).unwrap();
            let new = devices.start_pairing(&place.hub, Rights::Full, visit.asker());
            assert!(new.is_ok());
            let codes = [old, current_code(&devices).unwrap()];
            // It has also asked for everything that it could ever need, but the disk is slow.
            let writing = devices.saving();
            let asker = visit.asker();
            thread::scope(|scope| {
                let widening = scope.spawn(|| {
                    let id = lost.id();
                    let full = Some(Rights::Full);
                    devices.change(&place.hub, &id, None, full, &asker)
                });
                thread::sleep(Duration::from_millis(20));
                let taken = match rights {
                    Some(_) => devices.limit(&place.hub, &lost.id()).unwrap(),
                    None => devices.lock_out(&place.hub, &lost.id()),
                };
                let had = (visit.rights == Rights::Full).then_some(visit.grant);
                assert_eq!(taken, had);
                assert!(devices.check(Some(visit.grant)).is_err());
                drop(writing);
                assert!(widening.join().unwrap().is_err());
            });
            match rights {
                Some(_) => assert!(place.set(&devices, lost, Rights::ViewOnly, &visit.asker())),
                None => devices.save_lockout().unwrap(),
            }
            for code in codes {
                assert!(is_refused(&place.pair_with(&devices, code, "laptop", lost)));
                assert!(is_refused(&place.pair_with(
                    &devices,
                    code,
                    "new",
                    new_key()
                )));
            }
            let again = devices.start_pairing(&place.hub, Rights::Full, visit.asker());
            assert!(again.is_err());
            for devices in [&devices, &place.open()] {
                let known = devices.shown.get().devices;
                assert_eq!(known.first().map(|it| it.rights), rights);
            }
            place.show_code(&devices, Rights::Full);
        }
    }

    /// If the host dies before it's saved, the device is back in. So nobody should say that it's out.
    #[test]
    fn a_lockout_is_only_certain_once_its_saved() {
        let place = Place::new();
        let devices = place.open();
        let laptop = place.pair_new(&devices, "laptop", Rights::Full);
        let old_list = devices.lock().list();
        let writing = devices.saving();
        devices.lock_out(&place.hub, &laptop.id());
        assert_eq!(devices.standing(&laptop), Standing::Leaving);
        assert!(place.visit(&devices, laptop).is_none());
        // Somebody else was just saving something from before.
        devices.write(&old_list, &writing).unwrap();
        assert_eq!(devices.standing(&laptop), Standing::Leaving);
        drop(writing);
        devices.save_lockout().unwrap();
        assert_eq!(devices.standing(&laptop), Standing::Unknown);
        // The user has it back.
        place.show_code(&devices, Rights::Full);
        devices.lock().leaving.push(laptop);
        place.pair(&devices, "laptop", laptop);
        assert_eq!(devices.standing(&laptop), Standing::Welcome);
        assert!(devices.lock().leaving.is_empty());
    }

    /// What somebody has asked for before they were locked out doesn't count for others either.
    #[test]
    fn only_the_device_itself_can_give_up_rights_that_it_hasnt_any_more() {
        let place = Place::new();
        let devices = place.open();
        let [lost, phone] =
            ["laptop", "phone"].map(|it| place.pair_new(&devices, it, Rights::Full));
        let asker = place.visit(&devices, lost).unwrap().asker();
        devices.lock_out(&place.hub, &lost.id());
        let limit = Some(Rights::ViewOnly);
        let of_phone = devices.change(&place.hub, &phone.id(), None, limit, &asker);
        assert_eq!(of_phone.unwrap_err().code, PERMISSION_DENIED);
        let saved = place.open().shown.get().devices;
        let saved = saved.iter().find(|it| it.id == phone.id()).unwrap();
        assert_eq!(saved.rights, Rights::Full);
    }

    /// The device hasn't got the answer, so it introduces itself again. At that moment, somebody
    /// locks it out.
    #[test]
    fn an_introduction_never_undoes_a_lockout() {
        let place = Place::new();
        let devices = place.open();
        for round in 0..6 {
            let start = Instant::now();
            let lost = place.pair_new(&devices, "laptop", Rights::Full);
            // Most of this is the disk, and it will take about as long once more.
            let took = start.elapsed();
            thread::scope(|scope| {
                scope.spawn(|| place.pair(&devices, "laptop", lost));
                thread::sleep(took * round / 6);
                place.remove(&devices, lost).unwrap();
            });
            assert!(!devices.is_known(&lost) && !place.open().is_known(&lost));
        }
    }

    /// Somebody has a code with which they can only watch, and then another one is made for somebody
    /// else.
    #[test]
    fn a_code_only_gives_what_it_was_made_for() {
        let place = Place::new();
        let devices = place.open();
        place.show_code(&devices, Rights::ViewOnly);
        let code = current_code(&devices).unwrap();
        place.show_code(&devices, Rights::Full);
        let guest = new_key();
        assert!(is_refused(&place.pair_with(&devices, code, "guest", guest)));
        assert!(!devices.is_known(&guest));
        // The other one is still good.
        assert!(!is_refused(&place.pair(&devices, "laptop", new_key())));

        // While a computer sleeps, not every clock goes on.
        for clock in [0, 1] {
            place.show_code(&devices, Rights::Full);
            if let Some(waiting) = &mut devices.lock().waiting {
                match clock {
                    0 => waiting.until.0 = Instant::now(),
                    _ => waiting.until.1 = now(),
                }
            }
            assert!(is_refused(&place.pair(&devices, "late", new_key())));
            assert!(devices.pairing_door().is_none());
        }
    }

    /// After many outages, all that's left of them are connections without anybody at the other end.
    #[test]
    fn a_device_always_gets_in() {
        let place = Place::new();
        let devices = place.open();
        let laptop = place.pair_new(&devices, "laptop", Rights::ViewOnly);
        let visits: Vec<_> = (0..MOST_CONNECTIONS)
            .map(|_| place.visit(&devices, laptop).unwrap())
            .collect();
        for connection in &devices.lock().known[0].connections[1..] {
            thread::sleep(Duration::from_millis(1));
            connection.traffic.arrivals.note();
        }
        let one_more = place.visit(&devices, laptop).unwrap();
        assert!(visits[0].end.is_cancelled());
        let others = visits[1..].iter().chain([&one_more]);
        assert!(others.into_iter().all(|it| !it.end.is_cancelled()));
    }

    /// Nobody can write the list, because there's a folder in its place.
    #[test]
    fn a_broken_disk_locks_nobody_in() {
        let place = Place::new();
        let devices = place.open();
        let (laptop, phone) = (
            place.pair_new(&devices, "laptop", Rights::Full),
            place.pair_new(&devices, "phone", Rights::ViewOnly),
        );
        let visit = place.visit(&devices, laptop).unwrap();
        fs::remove_file(place.folder.path().join(FILE)).unwrap();
        fs::create_dir_all(place.folder.path().join(FILE).join("full")).unwrap();

        // More rights need the disk.
        place.show_code(&devices, Rights::Full);
        let tablet = new_key();
        assert!(is_refused(&place.pair(&devices, "tablet", tablet)));
        assert!(!devices.is_known(&tablet));
        assert!(!place.set(&devices, phone, Rights::Full, &Asker::default()));
        let visit_of_phone = place.visit(&devices, phone).unwrap();
        assert_eq!(visit_of_phone.rights, Rights::ViewOnly);

        // Fewer rights don't.
        let removed = place.remove(&devices, laptop).unwrap_err();
        assert!(
            removed.message.contains("locked out"),
            "{}",
            removed.message
        );
        assert!(visit.end.is_cancelled() && !devices.is_known(&laptop));
        assert_eq!(devices.standing(&laptop), Standing::Leaving);
    }

    #[test]
    fn who_was_here_is_saved_before_everybody_has_to_go() {
        let place = Place::new();
        let devices = place.open();
        let phone = place.pair_new(&devices, "phone", Rights::Full);
        let visit = place.visit(&devices, phone).unwrap();
        devices.save_visits();
        let saved = fs::read(&devices.path).unwrap();
        let saved: Vec<Saved> = serde_json::from_slice(&saved).unwrap();
        assert!(saved[0].last_seen.is_some());

        fs::remove_file(&devices.path).unwrap();
        drop(visit);
        place.runtime.shutdown_timeout(Duration::from_secs(10));
        assert!(!devices.path.exists());
    }

    #[test]
    fn a_damaged_list_lets_nobody_in() {
        let place = Place::new();
        let laptop = place.pair_new(&place.open(), "laptop", Rights::Full);
        let path = place.folder.path().join(FILE);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, &text[..text.len() / 2]).unwrap();
        assert!(!place.open().is_known(&laptop));
        assert!(path.with_extension("damaged.json").exists());
    }
}
