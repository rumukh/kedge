//! The hosts, for everything in the window.

use std::{
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use gpui_kit::{App, AppContext as _, Context, EventEmitter, Task};
use kedge_link::{
    client::{Options, Patience, Target},
    remote::{
        address::Address,
        code::Code,
        key::{DeviceId, DeviceKey},
        known::{self, Known},
        pairing::{own_name, pair},
        reach::Way,
    },
};
use tokio::{sync::mpsc::UnboundedReceiver, task::yield_now};

use crate::{
    host::{Device, Host, News},
    key::{HostId, SessionKey},
    link::{Connector, Link, Update},
    memory::Notebook,
    sessions::Entry,
    store::Store,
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
    /// Is there as long as this computer and another device get to know each other.
    pairing: Weak<()>,
}

/// How to get to other devices.
pub struct Reach {
    pub connector: Connector,
    /// Kedge's folder. It has the list of devices, and the key of this one.
    pub folder: PathBuf,
    /// Where the app remembers which sessions they have.
    pub memories: PathBuf,
    /// Knows whether the app may write there.
    pub store: Store,
}

/// Something is different in a host.
pub struct Changed {
    pub host: HostId,
    pub news: News,
}

impl EventEmitter<Changed> for Hosts {}

/// A host has said something about its extensions.
pub struct Extended {
    pub host: HostId,
    pub update: kedge_panels::reader::Update,
}

impl EventEmitter<Extended> for Hosts {}

impl Hosts {
    pub fn new(here: Host) -> Self {
        let nobody = Host::there(HostId::nobody(), Link::to_nowhere(), Device::unknown());
        Self {
            all: vec![here],
            nobody,
            reach: None,
            pairing: Weak::new(),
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
        match update {
            Update::Extensions(update) => cx.emit(Extended {
                host: id.clone(),
                update,
            }),
            // Whoever waits for this goes on after everybody has heard of what came before.
            Update::Arrived(arrived) => drop(arrived.send(())),
            update => {
                let news = self.get_mut(id).take(update);
                Self::tell(id, news, cx);
            }
        }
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

    /// Who this computer is for the others.
    pub fn own_id(&self, cx: &App) -> Task<Option<DeviceId>> {
        let Some(reach) = &self.reach else {
            return Task::ready(None);
        };
        let folder = reach.folder.clone();
        cx.background_spawn(async move {
            let key = DeviceKey::load(&folder).ok()?;
            Some(key.public().id())
        })
    }

    /// Changes the list of the devices that are paired with this one, and shows that at once. Every
    /// error is for the user.
    pub fn change_devices(
        &self,
        change: impl FnOnce(&Known) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let Some(reach) = &self.reach else {
            return Task::ready(Err("There's no list of devices.".into()));
        };
        let known = Known::new(&reach.folder);
        let work = async move { (change(&known), known.list().ok()) };
        let work = cx.background_spawn(work);
        cx.spawn(async move |this, cx| {
            let (done, list) = work.await;
            if let Some(list) = list {
                let _ = this.update(cx, |this, cx| this.set_devices(&list, cx));
            }
            done
        })
    }

    pub fn is_pairing(&self) -> bool {
        self.pairing.strong_count() > 0
    }

    /// Pairs this computer with the device that shows this code. The error is for the user.
    pub fn pair(
        &mut self,
        addresses: Vec<Address>,
        code: Code,
        cx: &mut Context<Self>,
    ) -> Task<Result<known::Device, String>> {
        let Some(reach) = &self.reach else {
            return Task::ready(Err("There's no list of devices.".into()));
        };
        let folder = reach.folder.clone();
        let link = self.here().link.clone();
        let work = async move {
            let name = own_name();
            let pairing = pair(&folder, &addresses, &code, &name);
            let device = link.with_tokio(pairing).await?;
            Ok::<_, String>((device, Known::new(&folder).list().ok()))
        };
        let work = cx.background_spawn(work);
        let is_pairing = Rc::new(());
        self.pairing = Rc::downgrade(&is_pairing);
        cx.spawn(async move |this, cx| {
            let _is_pairing = is_pairing;
            let (device, list) = work.await?;
            if let Some(list) = list {
                let _ = this.update(cx, |this, cx| this.set_devices(&list, cx));
            }
            Ok(device)
        })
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
        let notebook = Notebook::new(memory, reach.store.clone());
        let (link, updates) = reach.connector.connect(options, Some(notebook));
        self.all.push(Host::there(id.clone(), link, device));
        self.follow(id, updates, cx);
    }
}
