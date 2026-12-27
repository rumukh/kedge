//! The other devices that may connect to this host, and how a new one gets in.
//!
//! What counts is in the memory. A device that loses rights loses them there first, so that not even
//! a slow disk can keep it in. A device that gets rights only has them once they're saved.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use ahp_types::errors::ahp_error_codes::NOT_FOUND;
use kedge_core::time::Timestamp;
use kedge_link::{
    devices::{DevicesState, Network, PairedDevice, Pairing, PairingCode, Rights},
    remote::{
        address::Address,
        code::Code,
        key::{DeviceId, DeviceKey, PublicKey},
        known::free_among,
        pairing::{Introduction, Reply, own_name},
        tls::{Door, Purpose},
    },
    save,
    text::clean_name,
};
use serde::{Deserialize, Serialize};
use tokio::{runtime::Handle, sync::watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{hub::Hub, names, rpc::Fault, session::now, shared::AboutDevices};

/// In the host's folder.
const FILE: &str = "devices.json";

/// How long a code is good. The user only has to go from one device to the other.
const CODE_LIFETIME: Duration = Duration::from_secs(600);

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
    last_seen: Option<Timestamp>,
    #[serde(default)]
    address: Option<String>,
}

struct Known {
    saved: Saved,
    /// Ends all of its connections.
    end: CancellationToken,
    /// The connections, and since when they're there.
    connections: Vec<(Uuid, Timestamp)>,
}

/// Somebody is pairing a device.
struct Waiting {
    shown: Pairing,
    door: Door,
    paired_by: Option<String>,
    until: Instant,
    /// The device that has used the code. It may ask again if it hasn't got the answer.
    used_by: Option<PublicKey>,
}

#[derive(Default)]
struct Inner {
    known: Vec<Known>,
    waiting: Option<Waiting>,
}

pub struct Devices {
    path: PathBuf,
    key: DeviceKey,
    inner: Mutex<Inner>,
    /// Held by whoever writes the list, or needs it to stay as it is until it's written. Nobody who
    /// only wants to know something waits for that.
    saving: Mutex<()>,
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
    /// Fires when the device may not go on like this.
    pub end: CancellationToken,
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.devices.clone().leave(self);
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
            inner.add(saved, &stop);
        }
        let (wanted, _) = watch::channel(inner.wants_visitors());
        Ok(Self {
            path,
            key,
            shown: AboutDevices::new(inner.show(Network::default())),
            inner: Mutex::new(inner),
            saving: Mutex::new(()),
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
    pub fn is_known(&self, key: &PublicKey) -> bool {
        self.lock().known.iter().any(|it| it.saved.key == *key)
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
        saved.map_err(|error| Fault::internal(format!("The change couldn't be saved: {error}.")))
    }

    fn saving(&self) -> MutexGuard<'_, ()> {
        self.saving.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Saves the list as it is. Blocks.
    fn save(&self) -> Result<(), Fault> {
        let guard = self.saving();
        let list = self.lock().list();
        self.write(&list, &guard)
    }

    // Visits.

    /// Lets a device in that has proved who it is. `None` if somebody has removed it just now.
    pub fn admit(self: &Arc<Self>, hub: &Arc<Hub>, key: PublicKey, address: &str) -> Option<Visit> {
        let number = Uuid::now_v7();
        let visit = {
            let mut inner = self.lock();
            let known = inner.find(&key.id())?;
            known.connections.push((number, now()));
            known.saved.last_seen = Some(now());
            known.saved.address = Some(address.to_owned());
            Visit {
                devices: self.clone(),
                hub: hub.clone(),
                key,
                number,
                name: known.saved.name.clone(),
                rights: known.saved.rights,
                end: known.end.child_token(),
            }
        };
        self.tell(hub);
        Some(visit)
    }

    fn leave(self: Arc<Self>, visit: &Visit) {
        if let Some(known) = self.lock().find(&visit.key.id()) {
            known.connections.retain(|(it, _)| *it != visit.number);
            known.saved.last_seen = Some(now());
        }
        self.tell(&visit.hub);
        // It's only for information, so it doesn't matter if this doesn't work.
        let work = self.work.clone();
        work.spawn_blocking(move || self.save());
    }

    // Pairing.

    /// Makes a code. The addresses in the result are still missing. `paired_by` is the name of the
    /// device that asks for it, if it's another one.
    pub fn start_pairing(
        &self,
        hub: &Hub,
        rights: Rights,
        paired_by: Option<String>,
    ) -> Result<PairingCode, Fault> {
        let failed = |error: io::Error| Fault::internal(format!("Can't make a code: {error}."));
        let code = Code::random().map_err(failed)?;
        let keys = code.keys().map_err(failed)?;
        let device = keys.device.public();
        let door = Door::new(&keys.host, Purpose::Pair, move |key| *key == device);
        let door = door.map_err(failed)?;
        let id = Uuid::now_v7().to_string();
        let expires_at = names::time(now() + CODE_LIFETIME);
        let shown = Pairing {
            id: id.clone(),
            rights,
            expires_at: expires_at.clone(),
            used_by: None,
        };
        self.lock().waiting = Some(Waiting {
            shown,
            door,
            paired_by,
            until: Instant::now() + CODE_LIFETIME,
            used_by: None,
        });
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

    /// Forgets a code that's too old. Returns when to look again.
    pub fn end_old_pairing(&self, hub: &Hub) -> Option<Instant> {
        let (was_old, next) = {
            let waiting = &mut self.lock().waiting;
            let old = waiting.take_if(|waiting| waiting.until <= Instant::now());
            (old.is_some(), waiting.as_ref().map(|it| it.until))
        };
        if was_old {
            self.tell(hub);
        }
        next
    }

    /// How to answer a device that wants to be paired. `None` if nobody waits for one.
    pub fn pairing_door(&self) -> Option<Door> {
        let inner = self.lock();
        let waiting = inner.waiting.as_ref().filter(|it| it.is_good());
        waiting.map(|waiting| waiting.door.clone())
    }

    /// A device that knows the code says who it is. Blocks.
    pub fn introduce(
        &self,
        hub: &Hub,
        introduction: &Introduction,
        address: &str,
        addresses: Vec<Address>,
    ) -> Reply {
        let key = introduction.key;
        let guard = self.saving();
        let (list, new) = {
            let inner = &mut *self.lock();
            let Some(waiting) = inner.waiting.as_mut().filter(|it| it.is_good()) else {
                let problem = "This code isn't good any more. `kedge pair` makes a new one.";
                return Reply::Refused(problem.into());
            };
            if *waiting.used_by.get_or_insert(key) != key {
                let problem = "Another device has already used this code. If you don't know which \
                               one that was, look at `kedge devices` over there.";
                return Reply::Refused(problem.into());
            }
            let mut list = inner
                .known
                .iter()
                .map(|it| it.saved.clone())
                .collect::<Vec<_>>();
            list.retain(|it| it.key != key);
            let others = list.iter().map(|it| it.name.as_str());
            let new = Saved {
                name: free_among(&clean_name(&introduction.name), others),
                key,
                rights: waiting.shown.rights,
                paired_at: now(),
                paired_by: waiting.paired_by.clone(),
                last_seen: None,
                address: Some(address.to_owned()),
            };
            list.push(new.clone());
            (list, new)
        };
        if let Err(fault) = self.write(&list, &guard) {
            return Reply::Refused(fault.message);
        }
        let rights = new.rights;
        {
            let inner = &mut *self.lock();
            // If it was here with other rights, it has to come back.
            inner.remove(&key.id());
            inner.add(new, &self.stop);
            if let Some(waiting) = &mut inner.waiting {
                waiting.shown.used_by = waiting.used_by.map(|key| key.id());
            }
        }
        drop(guard);
        self.tell(hub);
        tracing::info!(device = %key.id(), address, ?rights, "a device was paired");
        Reply::Welcome {
            name: own_name(),
            key: self.key.public(),
            rights,
            addresses,
        }
    }

    // Changes.

    /// Blocks.
    pub fn change(
        &self,
        hub: &Hub,
        id: &DeviceId,
        name: Option<&str>,
        rights: Option<Rights>,
    ) -> Result<(), Fault> {
        // This doesn't wait for anything.
        if rights == Some(Rights::ViewOnly) {
            let inner = &mut *self.lock();
            inner.set_rights(id, Rights::ViewOnly, &self.stop)?;
            inner.end_code_of(id);
        }
        self.tell(hub);
        let guard = self.saving();
        let mut list = self.lock().list();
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

    /// Locks a device out, whatever the disk does. If it's gone already, that's fine: somebody may
    /// have asked twice because of a lost connection. Blocks.
    pub fn remove(&self, hub: &Hub, id: &DeviceId) -> Result<(), Fault> {
        {
            let inner = &mut *self.lock();
            if inner.remove(id) {
                tracing::info!(device = %id, "a device was removed");
            }
            inner.end_code_of(id);
        }
        self.tell(hub);
        self.save().map_err(|fault| {
            let problem = "The device is locked out, but only until the host starts again.";
            Fault::internal(format!("{problem} {}", fault.message))
        })
    }
}

impl Waiting {
    fn is_good(&self) -> bool {
        self.until > Instant::now()
    }
}

impl Inner {
    fn list(&self) -> Vec<Saved> {
        self.known.iter().map(|known| known.saved.clone()).collect()
    }

    fn find(&mut self, id: &DeviceId) -> Option<&mut Known> {
        self.known.iter_mut().find(|it| it.saved.key.id() == *id)
    }

    fn add(&mut self, saved: Saved, stop: &CancellationToken) {
        self.known.push(Known {
            saved,
            end: stop.child_token(),
            connections: Vec::new(),
        });
    }

    /// Returns false if there's no such device.
    fn remove(&mut self, id: &DeviceId) -> bool {
        let is_it = |known: &mut Known| known.saved.key.id() == *id;
        let removed = self.known.extract_if(.., is_it);
        removed.map(|known| known.end.cancel()).count() > 0
    }

    /// A device can use its code again if it hasn't got the answer. But it shouldn't get back what
    /// somebody has taken from it since.
    fn end_code_of(&mut self, id: &DeviceId) {
        let is_its = |waiting: &mut Waiting| waiting.used_by.is_some_and(|key| key.id() == *id);
        self.waiting.take_if(is_its);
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
            known.saved.rights = rights;
            known.end.cancel();
            known.end = stop.child_token();
        }
        Ok(())
    }

    fn wants_visitors(&self) -> bool {
        !self.known.is_empty() || self.waiting.is_some()
    }

    fn show(&self, network: Network) -> DevicesState {
        let devices = self.known.iter().map(|known| {
            let saved = &known.saved;
            let since = known.connections.iter().map(|(_, since)| *since).min();
            PairedDevice {
                id: saved.key.id(),
                name: saved.name.clone(),
                rights: saved.rights,
                paired_at: names::time(saved.paired_at),
                paired_by: saved.paired_by.clone(),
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

        fn pair(&self, devices: &Devices, name: &str, key: PublicKey) -> Reply {
            let introduction = Introduction {
                name: name.into(),
                key,
            };
            devices.introduce(&self.hub, &introduction, "10.0.0.2", Vec::new())
        }

        /// With a code that's just been made.
        fn pair_new(&self, devices: &Devices, name: &str, rights: Rights) -> PublicKey {
            let key = new_key();
            devices.start_pairing(&self.hub, rights, None).unwrap();
            let reply = self.pair(devices, name, key);
            assert!(matches!(reply, Reply::Welcome { rights: got, .. } if got == rights));
            key
        }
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

        let paired_by = Some("tower".to_owned());
        let code = devices.start_pairing(&place.hub, Rights::Full, paired_by);
        assert!(*devices.wanted.borrow());
        assert!(devices.pairing_door().is_some());
        let first = place.pair(&devices, "laptop", laptop);
        assert!(matches!(first, Reply::Welcome { .. }));
        // It hasn't got the answer, so it asks again.
        assert_eq!(place.pair(&devices, "laptop", laptop), first);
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
        let rename = |name| devices.change(&place.hub, &first.id(), Some(name), None);
        assert!(rename("laptop\u{202e}-2").is_err());
        rename("  desk ").unwrap();
        assert_eq!(names()[0], "desk");
    }

    #[test]
    fn other_rights_count_at_once() {
        let place = Place::new();
        let devices = place.open();
        let laptop = place.pair_new(&devices, "laptop", Rights::Full);
        let visit = || devices.admit(&place.hub, laptop, "10.0.0.2");
        let set = |rights| {
            let id = laptop.id();
            devices.change(&place.hub, &id, None, Some(rights)).unwrap();
        };

        let first = visit().unwrap();
        assert!(devices.shown.get().devices[0].connected_since.is_some());
        set(Rights::Full);
        assert!(!first.end.is_cancelled(), "that's what it had");
        set(Rights::ViewOnly);
        assert!(first.end.is_cancelled());
        let again = place.pair(&devices, "laptop", laptop);
        assert!(
            matches!(again, Reply::Refused(_)),
            "its code gives nothing back"
        );
        drop(first);
        assert!(devices.shown.get().devices[0].connected_since.is_none());
        let second = visit().unwrap();
        assert_eq!(second.rights, Rights::ViewOnly);
        assert_eq!(place.open().shown.get().devices[0].rights, Rights::ViewOnly);

        let phone = place.pair_new(&devices, "phone", Rights::Full);
        devices.remove(&place.hub, &phone.id()).unwrap();
        let again = place.pair(&devices, "phone", phone);
        assert!(
            matches!(again, Reply::Refused(_)),
            "it can't come back with its code"
        );
        assert!(*devices.wanted.borrow());
        devices.remove(&place.hub, &laptop.id()).unwrap();
        assert!(second.end.is_cancelled());
        assert!(visit().is_none() && !devices.is_known(&laptop));
        assert!(!*devices.wanted.borrow(), "there's nobody left to wait for");
        assert!(!place.open().is_known(&laptop));
        // For whoever hasn't got the answer.
        devices.remove(&place.hub, &laptop.id()).unwrap();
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
        let visit = devices.admit(&place.hub, laptop, "10.0.0.2").unwrap();
        fs::remove_file(place.folder.path().join(FILE)).unwrap();
        fs::create_dir_all(place.folder.path().join(FILE).join("full")).unwrap();

        // More rights need the disk.
        devices
            .start_pairing(&place.hub, Rights::Full, None)
            .unwrap();
        let tablet = new_key();
        assert!(matches!(
            place.pair(&devices, "tablet", tablet),
            Reply::Refused(_)
        ));
        assert!(!devices.is_known(&tablet));
        let widen = devices.change(&place.hub, &phone.id(), None, Some(Rights::Full));
        assert!(widen.is_err());
        let visit_of_phone = devices.admit(&place.hub, phone, "10.0.0.3").unwrap();
        assert_eq!(visit_of_phone.rights, Rights::ViewOnly);

        // Fewer rights don't.
        let removed = devices.remove(&place.hub, &laptop.id()).unwrap_err();
        assert!(
            removed.message.contains("locked out"),
            "{}",
            removed.message
        );
        assert!(visit.end.is_cancelled() && !devices.is_known(&laptop));
    }

    #[test]
    fn a_slow_disk_doesnt_keep_a_device_in() {
        let place = Place::new();
        let devices = place.open();
        let laptop = place.pair_new(&devices, "laptop", Rights::Full);
        let visit = devices.admit(&place.hub, laptop, "10.0.0.2").unwrap();
        let writing = devices.saving();
        thread::scope(|scope| {
            let removing = scope.spawn(|| devices.remove(&place.hub, &laptop.id()));
            while !visit.end.is_cancelled() {
                thread::sleep(Duration::from_millis(1));
            }
            assert!(!devices.is_known(&laptop));
            assert!(!removing.is_finished());
            drop(writing);
            removing.join().unwrap().unwrap();
        });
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
