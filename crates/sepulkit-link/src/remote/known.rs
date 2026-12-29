//! The devices that can be controlled from here.
//!
//! They're in a file in Sepulkit's folder, because every program with a user interface needs them,
//! also when there's no host on this device.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use tokio_util::task::TaskTracker;

use super::{
    address::Address,
    key::{DeviceId, PublicKey},
};
use crate::{devices::Rights, save, text::clean_name};

/// In Sepulkit's folder.
pub const KNOWN_FILE: &str = "remote-hosts.json";

/// A device can have several networks, but nobody needs more than this.
const MOST_ADDRESSES: usize = 12;

/// Newer times than this aren't worth writing the file again.
const MOMENT: Duration = Duration::from_secs(60);

/// The changes that this program is just saving in the background.
static SAVING: LazyLock<TaskTracker> = LazyLock::new(TaskTracker::new);

/// Waits until everything is saved that this program has learned about other devices. One that ends
/// without this may forget it.
pub async fn saved() {
    SAVING.close();
    SAVING.wait().await;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Nobody else has the same one. At first, it's what the device calls itself, but from then on,
    /// only the user can change it. Otherwise, one could take the name of another one, and get what
    /// was meant for that.
    pub name: String,
    pub key: PublicKey,
    /// What this device may do there, as of the last connection.
    pub rights: Rights,
    /// The one that worked last comes first.
    pub addresses: Vec<Address>,
    /// When there was a connection for the last time. It's only right to the minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<SystemTime>,
}

impl Device {
    pub fn id(&self) -> DeviceId {
        self.key.id()
    }

    fn was_seen(&mut self, at: SystemTime) {
        let is_later = |before| at.duration_since(before).is_ok_and(|later| later >= MOMENT);
        // If it's in the future, the clock was wrong.
        let before = self.last_seen.filter(|it| *it <= SystemTime::now());
        if before.is_none_or(is_later) {
            self.last_seen = Some(at);
        }
    }
}

/// Knows that something has changed, but not what.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp(Option<(SystemTime, u64)>);

/// The list. It's cheap to clone, and everything in here blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    path: PathBuf,
}

impl Known {
    pub fn new(folder: &Path) -> Self {
        Self {
            path: folder.join(KNOWN_FILE),
        }
    }

    pub fn list(&self) -> io::Result<Vec<Device>> {
        let text = match fs::read(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            text => text?,
        };
        serde_json::from_slice(&text).map_err(|error| {
            let problem = format!("{} is damaged: {error}", self.path.display());
            io::Error::new(io::ErrorKind::InvalidData, problem)
        })
    }

    pub fn get(&self, id: &DeviceId) -> io::Result<Option<Device>> {
        let mut list = self.list()?.into_iter();
        Ok(list.find(|device| device.id() == *id))
    }

    /// Does this in the background. Only [`saved`] waits for it.
    pub fn later(self, work: impl FnOnce(&Self) -> io::Result<()> + Send + 'static) {
        SAVING.spawn_blocking(move || {
            if let Err(error) = work(&self) {
                tracing::warn!(%error, "couldn't change the list of devices");
            }
        });
    }

    /// Changes the list, also if other programs do the same at this moment.
    pub fn change<T>(&self, change: impl FnOnce(&mut Vec<Device>) -> T) -> io::Result<T> {
        let _lock = save::lock(&self.path)?;
        let before = self.list()?;
        let mut list = before.clone();
        let result = change(&mut list);
        if list != before {
            save::replace(&self.path, &serde_json::to_vec_pretty(&list)?)?;
        }
        Ok(result)
    }

    /// Remembers a device after pairing. If it's known already, it keeps the name that it has here.
    pub fn add(&self, mut device: Device) -> io::Result<Device> {
        device.addresses.truncate(MOST_ADDRESSES);
        self.change(|list| {
            match list.iter_mut().find(|it| it.key == device.key) {
                Some(known) => {
                    device.name.clone_from(&known.name);
                    known.clone_from(&device);
                }
                None => {
                    device.name = free_name(&device.name, list);
                    list.push(device.clone());
                }
            }
            device
        })
    }

    /// The error is for the user.
    pub fn rename(&self, id: &DeviceId, name: &str) -> Result<Device, String> {
        let name = clean_name(name);
        let renamed = self.change(|list| {
            let is_it = |device: &Device| device.id() == *id;
            if list.iter().any(|it| !is_it(it) && is_same(&it.name, &name)) {
                return Err(format!("There's another device with the name {name}."));
            }
            let device = list.iter_mut().find(|it| is_it(it));
            let device = device.ok_or("This device isn't in the list any more.")?;
            device.name = name;
            Ok(device.clone())
        });
        renamed.map_err(|error| error.to_string())?
    }

    /// Forgets a device. It still knows this one, until somebody removes that there as well.
    pub fn forget(&self, id: &DeviceId) -> io::Result<()> {
        self.change(|list| list.retain(|device| device.id() != *id))
    }

    /// What the device has said about itself this time, and where it was found.
    pub fn update(
        &self,
        id: &DeviceId,
        found_at: Option<&Address>,
        news: Option<(Rights, &[Address])>,
    ) -> io::Result<()> {
        self.change(|list| {
            let Some(at) = list.iter().position(|device| device.id() == *id) else {
                return;
            };
            let mut device = list.remove(at);
            device.was_seen(SystemTime::now());
            if let Some((rights, addresses)) = news {
                device.rights = rights;
                // The others stay behind them: one may be a name that only works in some networks.
                let addresses = addresses.iter().take(MOST_ADDRESSES).cloned().collect();
                let old = std::mem::replace(&mut device.addresses, addresses);
                let first = old.first().cloned();
                device.addresses.extend(old);
                device.addresses.splice(0..0, first);
            }
            device.addresses.splice(0..0, found_at.cloned());
            let mut seen = Vec::new();
            device.addresses.retain(|address| {
                let is_new = !seen.contains(address);
                seen.push(address.clone());
                is_new
            });
            device.addresses.truncate(MOST_ADDRESSES);
            list.insert(at, device);
        })
    }

    /// The device was still there at this time.
    pub fn note_seen(&self, id: &DeviceId, at: SystemTime) -> io::Result<()> {
        self.change(|list| {
            if let Some(device) = list.iter_mut().find(|device| device.id() == *id) {
                device.was_seen(at);
            }
        })
    }

    /// Finds a device by its name, the start of its name or its ID. The error is for the user.
    pub fn find(&self, name: &str) -> Result<Device, String> {
        let list = self.list().map_err(|error| error.to_string())?;
        let name = name.trim();
        let is_it = |device: &&Device| is_same(&device.name, name) || device.id().as_str() == name;
        if let Some(device) = list.iter().find(is_it) {
            return Ok(device.clone());
        }
        let start = name.to_lowercase();
        let fits =
            |device: &&Device| !start.is_empty() && device.name.to_lowercase().starts_with(&start);
        let fitting: Vec<&Device> = list.iter().filter(fits).collect();
        match fitting[..] {
            [device] => Ok(device.clone()),
            [] if list.is_empty() => Err(format!(
                "This device isn't paired with any other yet, so it doesn't know {name}. \
                 `sepulkit pair` on the other one shows how."
            )),
            [] => {
                let names: Vec<&str> = list.iter().map(|device| &*device.name).collect();
                Err(format!(
                    "There's no device {name}. There's {}.",
                    names.join(", ")
                ))
            }
            _ => Err(format!("Several devices start with {name}.")),
        }
    }

    /// Cheap enough to ask every second. If it's another one than before, the list has changed.
    pub fn stamp(&self) -> Stamp {
        let info = fs::metadata(&self.path);
        Stamp(
            info.and_then(|info| Ok((info.modified()?, info.len())))
                .ok(),
        )
    }
}

/// People don't care about upper and lower case, and neither do computers' names.
fn is_same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The user has to be able to tell devices apart, so each has a name of its own.
pub fn free_name(name: &str, others: &[Device]) -> String {
    free_among(name, others.iter().map(|device| device.name.as_str()))
}

pub fn free_among<'a>(name: &str, others: impl Iterator<Item = &'a str> + Clone) -> String {
    let is_free = |name: &str| !others.clone().any(|other| is_same(other, name));
    if is_free(name) {
        return name.to_owned();
    }
    let mut numbers = 2..;
    let mut names = numbers.by_ref().map(|number| format!("{name}-{number}"));
    names.find(|name| is_free(name)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::key::DeviceKey;

    fn device(name: &str, addresses: &[&str]) -> Device {
        let folder = tempfile::tempdir().unwrap();
        Device {
            name: name.into(),
            key: DeviceKey::load(folder.path()).unwrap().public(),
            rights: Rights::Full,
            addresses: addresses.iter().map(|it| it.parse().unwrap()).collect(),
            last_seen: None,
        }
    }

    fn addresses(device: &Device) -> Vec<String> {
        device.addresses.iter().map(Address::to_string).collect()
    }

    #[test]
    fn every_device_has_a_name_of_its_own() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::new(folder.path());
        assert_eq!(known.list().unwrap(), []);
        assert!(known.find("server").unwrap_err().contains("sepulkit pair"));

        let first = known.add(device("server", &["10.0.0.1"])).unwrap();
        let second = known.add(device("Server", &["10.0.0.2"])).unwrap();
        assert_eq!([&*first.name, &*second.name], ["server", "Server-2"]);
        // Paired once more, it's still the same one.
        let again = known.add(first.clone()).unwrap();
        assert_eq!((&*again.name, known.list().unwrap().len()), ("server", 2));

        assert_eq!(known.find("SERVER"), Ok(first.clone()));
        assert_eq!(known.find(second.id().as_str()), Ok(second.clone()));
        assert!(known.find("serv").unwrap_err().starts_with("Several"));
        assert!(
            known
                .find("laptop")
                .unwrap_err()
                .contains("There's server, Server-2.")
        );

        assert!(known.rename(&second.id(), "server").is_err());
        let renamed = known.rename(&second.id(), " attic\u{202e} ").unwrap();
        assert_eq!(renamed.name, "attic\\u{202e}");
        assert_eq!(known.find("at"), Ok(renamed.clone()));
        assert_eq!(known.add(second.clone()).unwrap().name, renamed.name);

        known.forget(&first.id()).unwrap();
        assert_eq!(known.get(&first.id()).unwrap(), None);
    }

    #[test]
    fn what_worked_last_comes_first() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::new(folder.path());
        let id = known
            .add(device("server", &["server", "10.0.0.1"]))
            .unwrap()
            .id();
        let now = || known.get(&id).unwrap().unwrap();
        let before = known.stamp();

        known
            .update(&id, Some(&"10.0.0.1".parse().unwrap()), None)
            .unwrap();
        assert_eq!(addresses(&now()), ["10.0.0.1", "server"]);
        assert_ne!(known.stamp(), before);

        // It has moved, and now it's also in Tailscale. The name isn't in its own list.
        let new = ["10.0.0.9", "100.64.0.1"].map(|it| it.parse().unwrap());
        known
            .update(&id, None, Some((Rights::ViewOnly, &new)))
            .unwrap();
        let expected = ["10.0.0.1", "10.0.0.9", "100.64.0.1", "server"];
        assert_eq!(addresses(&now()), expected);
        assert_eq!(now().rights, Rights::ViewOnly);

        let before = known.stamp();
        known
            .update(&id, None, Some((Rights::ViewOnly, &new)))
            .unwrap();
        assert_eq!(known.stamp(), before, "nothing new, so nothing is written");

        // Nobody needs that many, and comparing them all would take an hour.
        let many: Vec<Address> = (0..1_000_000)
            .map(|it: u32| Address::new(std::net::Ipv4Addr::from(it), 1))
            .collect();
        known
            .update(&id, None, Some((Rights::ViewOnly, &many)))
            .unwrap();
        assert_eq!(now().addresses.len(), MOST_ADDRESSES);
        assert_eq!(addresses(&now())[0], "10.0.0.1");
    }

    #[test]
    fn it_remembers_when_a_device_was_there() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::new(folder.path());
        let id = known.add(device("server", &[])).unwrap().id();
        let saw = |ago: u64| {
            let at = SystemTime::now() - Duration::from_secs(ago);
            known.note_seen(&id, at).unwrap();
            let seen = known.get(&id).unwrap().unwrap().last_seen;
            seen == Some(at)
        };
        assert!(saw(3_600));
        assert!(!saw(3_590), "that's too close");
        assert!(!saw(7_200), "that's older");
        assert!(saw(600));
    }

    #[test]
    fn a_damaged_list_is_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::new(folder.path());
        fs::write(folder.path().join(KNOWN_FILE), "[{").unwrap();
        assert!(known.list().is_err());
        assert!(known.add(device("server", &[])).is_err());
        assert_eq!(
            fs::read_to_string(folder.path().join(KNOWN_FILE)).unwrap(),
            "[{"
        );
    }
}
