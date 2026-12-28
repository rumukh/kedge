//! The hosts, for everything in the window.

use std::time::{Duration, Instant};

use gpui_kit::{Context, EventEmitter};
use tokio::{sync::mpsc::UnboundedReceiver, task::yield_now};

use crate::{
    host::{Host, News},
    key::{HostId, SessionKey},
    link::Update,
    sessions::Entry,
};

/// The window waits no longer than this for updates, however many there are.
const SLICE: Duration = Duration::from_millis(4);

/// There's always the one on this computer. Others may follow it.
pub struct Hosts {
    all: Vec<Host>,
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
        Self { all: vec![here] }
    }

    pub fn here(&self) -> &Host {
        &self.all[0]
    }

    pub fn get(&self, id: &HostId) -> &Host {
        let found = self.all.iter().find(|host| host.id == *id);
        found.unwrap_or(&self.all[0])
    }

    pub fn get_mut(&mut self, id: &HostId) -> &mut Host {
        let found = self.all.iter().position(|host| host.id == *id);
        &mut self.all[found.unwrap_or(0)]
    }

    pub fn iter(&self) -> impl Iterator<Item = &Host> {
        self.all.iter()
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.all.iter().flat_map(|host| host.sessions.iter())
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
