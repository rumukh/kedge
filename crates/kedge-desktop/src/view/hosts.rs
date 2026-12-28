//! The hosts, for everything in the window.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui_kit::{Context, EventEmitter};
use kedge_link::{
    client::{Options, Patience, Target},
    remote::{known, reach::Way},
};
use tokio::{sync::mpsc::UnboundedReceiver, task::yield_now};

use crate::{
    host::{Device, Host, News},
    key::{HostId, SessionKey},
    link::{Connector, Link, Update},
    memory::Notebook,
    sessions::Entry,
};

/// The window waits no longer than this for updates, however many there are.
const SLICE: Duration = Duration::from_millis(4);

/// There's always the one on this computer. Those on other devices follow it.
///
/// Nobody ever gets another host than the one that they've asked for. Otherwise, something could
/// happen on the wrong computer.
pub struct Hosts {
    all: Vec<Host>,
    /// For whoever asks for a host that isn't here. Nothing gets anywhere from it.
    nobody: Host,
    reach: Option<Reach>,
}

/// How to get to other devices.
pub struct Reach {
    pub connector: Connector,
    /// Kedge's folder. It has the list of devices, and the key of this one.
    pub folder: PathBuf,
    /// Where the app remembers which sessions they have.
    pub memories: PathBuf,
}

/// Something is different in a host.
pub struct Changed {
    pub host: HostId,
    pub news: News,
}

impl EventEmitter<Changed> for Hosts {}

impl Hosts {
    pub fn new(here: Host) -> Self {
        let nobody = Host::there(HostId::nobody(), Link::to_nowhere(), Device::unknown());
        Self {
            all: vec![here],
            nobody,
            reach: None,
        }
    }

    /// Without this, there are no other devices.
    pub fn set_reach(&mut self, reach: Reach) {
        self.reach = Some(reach);
    }

    pub fn here(&self) -> &Host {
        &self.all[0]
    }

    pub fn get(&self, id: &HostId) -> &Host {
        let found = self.all.iter().find(|host| host.id == *id);
        found.unwrap_or(&self.nobody)
    }

    pub fn get_mut(&mut self, id: &HostId) -> &mut Host {
        let found = self.all.iter_mut().find(|host| host.id == *id);
        found.unwrap_or(&mut self.nobody)
    }

    /// All of them that the user knows.
    pub fn iter(&self) -> impl Iterator<Item = &Host> {
        let is_known = |host: &&Host| host.device.as_ref().is_none_or(|it| it.is_paired);
        self.all.iter().filter(is_known)
    }

    /// Those on which the user can work, and not only watch.
    pub fn places(&self) -> impl Iterator<Item = &Host> {
        self.iter().filter(|host| host.can_change())
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.iter().flat_map(|host| host.sessions.iter())
    }

    /// Only those of which the state is known at the moment.
    pub fn current_entries(&self) -> impl Iterator<Item = &Entry> {
        let now = Instant::now();
        let there = self.iter().filter(move |host| host.is_there(now));
        there.flat_map(|host| host.sessions.iter())
    }

    pub fn entry(&self, key: &SessionKey) -> Option<&Entry> {
        self.get(&key.host).sessions.get(&key.session)
    }

    pub fn take(&mut self, id: &HostId, update: Update, cx: &mut Context<Self>) {
        let news = self.get_mut(id).take(update);
        Self::tell(id, news, cx);
    }

    /// The user has seen this session.
    pub fn mark_read(&mut self, key: &SessionKey, cx: &mut Context<Self>) {
        let news = self.get_mut(&key.host).mark_read(&key.session);
        Self::tell(&key.host, news, cx);
    }

    fn tell(id: &HostId, news: Vec<News>, cx: &mut Context<Self>) {
        for news in news {
            let host = id.clone();
            cx.emit(Changed { host, news });
        }
    }

    /// Takes everything that comes from now on.
    pub fn follow(
        &mut self,
        id: HostId,
        mut updates: UnboundedReceiver<Update>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                let start = Instant::now();
                let taken = this.update(cx, |this, cx| {
                    this.take(&id, update, cx);
                    while start.elapsed() < SLICE
                        && let Ok(update) = updates.try_recv()
                    {
                        this.take(&id, update, cx);
                    }
                });
                if taken.is_err() {
                    return;
                }
                // Keys and the mouse go first.
                yield_now().await;
            }
        })
        .detach();
    }
}

/// Other devices.
impl Hosts {
    /// Takes the list of the devices that are paired with this one.
    pub fn set_devices(&mut self, devices: &[known::Device], cx: &mut Context<Self>) {
        let mut changed = Vec::new();
        for device in devices {
            let id = HostId::of(&device.id());
            let device = Device::from(device);
            let is_new = match self.all.iter_mut().find(|host| host.id == id) {
                Some(host) => host.set_device(device),
                None => {
                    self.add(id.clone(), device, cx);
                    true
                }
            };
            if is_new {
                changed.push(id);
            }
        }
        let is_there = |host: &Host| devices.iter().any(|it| HostId::of(&it.id()) == host.id);
        for host in self.all.iter_mut().filter(|host| !is_there(host)) {
            let Some(mut device) = host.device.clone() else {
                continue;
            };
            // Its connection stays. If the user pairs the two again, everything goes on.
            device.is_paired = false;
            if host.set_device(device) {
                changed.push(host.id.clone());
            }
        }
        for id in changed {
            Self::tell(&id, vec![News::Device, News::List], cx);
        }
    }

    /// Makes sure that this host is here. The user may have forgotten its device, but there's still
    /// a draft for one of its sessions.
    pub fn meet(&mut self, id: &HostId, cx: &mut Context<Self>) {
        if self.all.iter().all(|host| host.id != *id) {
            self.add(id.clone(), Device::unknown(), cx);
        }
    }

    fn add(&mut self, id: HostId, device: Device, cx: &mut Context<Self>) {
        let Some((reach, there)) = self.reach.as_ref().zip(id.device()) else {
            self.all.push(Host::there(id, Link::to_nowhere(), device));
            return;
        };
        let options = Options {
            to: Target::There(Way {
                folder: reach.folder.clone(),
                device: there,
            }),
            name: "kedge-desktop".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            patience: Patience::THERE,
        };
        let memory = reach.memories.join(format!("{}.json", id.file_name()));
        let (link, updates) = reach
            .connector
            .connect(options, Some(Notebook::new(memory)));
        self.all.push(Host::there(id.clone(), link, device));
        self.follow(id, updates, cx);
    }
}
