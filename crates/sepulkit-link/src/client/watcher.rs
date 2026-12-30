//! Hears that another device needs the user, for one that sleeps most of the time.
//!
//! This is a connection of its own, and it's as quiet as it can be: as long as nothing happens,
//! nobody says anything, and the phone in the pocket stays asleep. So it doesn't notice by itself
//! that it's dead. Whoever has a clock that wakes the device up calls [`Watcher::check`] every now
//! and then, for example every ten minutes. Networks forget silent connections, and they don't tell
//! anyone.

use std::time::Duration;

use ahp_types::{
    actions::ActionEnvelope,
    commands::{Implementation, InitializeParams},
    common::ROOT_RESOURCE_URI,
    state::SnapshotState,
};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use tokio::{
    sync::{
        mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
        oneshot,
    },
    task::spawn_blocking,
    time::{Instant, sleep_until},
};

use super::{
    Found, Greeting, Kind, Message, NOT_WELCOME, Open, Problem, VERSIONS, remember, rescue::Rescue,
};
use crate::{
    attention::{ATTENTION, Attention},
    devices::Rights,
    extension::{self, ADDRESSES_CHANGED, AddressesChanged, Introduction, Welcome},
    remote::{
        known::{Known, Stamp},
        reach::Way,
    },
};

/// How long the host may take to say that it's still there. The radio of a phone that has just woken
/// up needs a second or two.
const LONGEST_ANSWER: Duration = Duration::from_secs(5);

/// How long a search takes. If somebody has just come into another network, it may take a while until
/// there's a way through that one.
const LONG_SEARCH: Duration = Duration::from_secs(15);

/// The same after some of them that have found nothing. The other computer is probably off, and that
/// can be for the whole night.
const SHORT_SEARCH: Duration = Duration::from_secs(4);
const MANY_MISSES: u32 = 3;

/// A phone may have only one of these connections, so it doesn't need a name of its own.
const NAME: &str = "resting";

/// What a [`Watcher`] finds out.
#[derive(Clone, Debug, PartialEq)]
pub enum Watched {
    /// What needs the user there. It's always all of it.
    Attention(Attention),
    /// Whether it hears from the host.
    State(WatcherState),
    /// Whether it's doing something that mustn't be interrupted by falling asleep.
    Busy(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatcherState {
    Looking,
    /// As far as anybody knows. Only [`Watcher::check`] finds out.
    Connected,
    /// The other device can't be reached, for this reason. It's only looked for when somebody
    /// [wants that](Watcher::check).
    Away(String),
    /// The other device doesn't let this one in any more. Pairing the two again helps.
    LockedOut,
    /// The host there doesn't know that somebody may sleep.
    TooOld,
}

/// It ends when this is dropped.
pub struct Watcher(UnboundedSender<Wish>);

enum Wish {
    Check(oneshot::Sender<bool>),
    LookAgain,
}

impl Watcher {
    /// Starts at once. `name` and `version` are for information only.
    pub fn start(way: Way, name: String, version: String) -> (Self, UnboundedReceiver<Watched>) {
        let (wishes, queue) = unbounded_channel();
        let (news, received) = unbounded_channel();
        let task = Task {
            way,
            about: Implementation {
                name,
                version: Some(version),
                title: None,
            },
            wishes: queue,
            news,
            waiting: Vec::new(),
            is_busy: false,
            misses: 0,
        };
        tokio::spawn(task.run());
        (Self(wishes), received)
    }

    /// Finds out whether the connection still works. If it doesn't, or if there's none, this looks
    /// for a new one. That begins at once. Returns whether there's one in the end, which takes 20
    /// seconds at most, and the device has to stay awake for so long.
    pub fn check(&self) -> impl Future<Output = bool> + Send + use<> {
        let (sender, answer) = oneshot::channel();
        let _ = self.0.send(Wish::Check(sender));
        async move { answer.await.unwrap_or(false) }
    }

    /// The same without waiting for it, because the network is another one now.
    pub fn look_again(&self) {
        let _ = self.0.send(Wish::LookAgain);
    }
}

struct Task {
    way: Way,
    about: Implementation,
    wishes: UnboundedReceiver<Wish>,
    news: UnboundedSender<Watched>,
    /// They want to know whether there's a connection.
    waiting: Vec<oneshot::Sender<bool>>,
    is_busy: bool,
    /// How many searches in a row have found nothing.
    misses: u32,
}

/// Nobody needs this any more.
struct Over;

impl Task {
    async fn run(mut self) {
        while let Ok(()) = self.go_on().await {}
    }

    /// Looks for the host once, and stays with it for as long as the connection works. If there's
    /// none, this waits until somebody wants it to look again.
    async fn go_on(&mut self) -> Result<(), Over> {
        self.set_busy(true);
        self.tell(Watched::State(WatcherState::Looking));
        let stamp = self.stamp().await;
        let problem = match self.search().await? {
            Ok(found) => match self.follow(found).await? {
                // It has just been there, so it's worth another look at once.
                true => return Ok(()),
                false => None,
            },
            Err(problem) => Some(problem),
        };
        let state = match problem {
            None => WatcherState::TooOld,
            Some(problem) if problem.text == NOT_WELCOME => WatcherState::LockedOut,
            Some(problem) => WatcherState::Away(problem.text),
        };
        self.misses += 1;
        let is_locked_out = state == WatcherState::LockedOut;
        self.tell(Watched::State(state));
        self.answer(false);
        self.set_busy(false);
        loop {
            match self.wishes.recv().await.ok_or(Over)? {
                Wish::Check(sender) => self.waiting.push(sender),
                Wish::LookAgain => self.misses = 0,
            }
            // Every try of somebody who isn't let in looks like an attack.
            if !is_locked_out || self.stamp().await != stamp {
                return Ok(());
            }
            self.answer(false);
        }
    }

    /// When the list of devices has changed for the last time.
    async fn stamp(&self) -> Option<Stamp> {
        let known = Known::new(&self.way.folder);
        spawn_blocking(move || known.stamp()).await.ok()
    }

    async fn search(&mut self) -> Result<Result<Found, Problem>, Over> {
        let patience = match self.misses {
            0..MANY_MISSES => LONG_SEARCH,
            _ => SHORT_SEARCH,
        };
        let mut rescue = Rescue::new(self.way.clone(), self.greeting());
        let mut end = Instant::now() + patience;
        loop {
            tokio::select! {
                biased;
                wish = self.wishes.recv() => match wish.ok_or(Over)? {
                    Wish::Check(sender) => self.waiting.push(sender),
                    Wish::LookAgain => {
                        rescue.look_anew();
                        end = Instant::now() + LONG_SEARCH;
                    }
                },
                found = rescue.found() => match found {
                    Err(problem) if problem.kind != Kind::Clear => {}
                    found => return Ok(found),
                },
                () = sleep_until(end) => {
                    let not_yet = || "The other device hasn't answered.".to_owned();
                    let problem = rescue.problem().unwrap_or_else(not_yet);
                    return Ok(Err(Problem::unclear(problem)));
                }
            }
        }
    }

    /// This always says hello as if it was the first time. Then the host answers with everything that
    /// needs the user, and nobody has to know what has happened in between.
    fn greeting(&self) -> Greeting {
        let channels = vec![ATTENTION.to_owned()];
        let params = InitializeParams {
            channel: ROOT_RESOURCE_URI.to_owned(),
            meta: extension::to_meta(&Introduction {
                rests: true,
                ..Introduction::default()
            }),
            protocol_versions: VERSIONS.map(str::to_owned).into(),
            client_id: NAME.into(),
            client_info: Some(self.about.clone()),
            initial_subscriptions: Some(channels.clone()),
            locale: None,
            capabilities: None,
        };
        let message = json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params,
        });
        Greeting {
            message: message.to_string(),
            channels,
            zone: None,
        }
    }

    /// Returns when the connection is lost, or false if the host is too old for this.
    async fn follow(&mut self, found: Found) -> Result<bool, Over> {
        let Found {
            mut connection,
            hello,
            ..
        } = found;
        let welcome: Option<Welcome> = extension::from_meta(hello.meta.as_ref());
        let Some(welcome) = welcome.filter(|welcome| welcome.silence.is_some()) else {
            connection.outgoing.finish().await;
            return Ok(false);
        };
        let rights = welcome.rights;
        remember(&self.way, welcome);
        self.misses = 0;
        for snapshot in hello.snapshots.into_iter().flatten() {
            if let SnapshotState::Unknown(state) = &snapshot.state
                && snapshot.resource == ATTENTION
                && let Ok(attention) = Attention::deserialize(state)
            {
                self.tell(Watched::Attention(attention));
            }
        }
        self.tell(Watched::State(WatcherState::Connected));
        self.answer(true);
        self.set_busy(false);

        let mut asked = None;
        let mut last_question = 0;
        loop {
            let too_late = asked.map(|asked: Instant| asked + LONGEST_ANSWER);
            tokio::select! {
                biased;
                line = connection.lines.next() => {
                    let Ok(Some(line)) = line else { return Ok(true) };
                    self.set_busy(true);
                    if let Err(error) = self.hear(line, rights) {
                        tracing::warn!("ignored a message of the host: {error}");
                    }
                    // Whatever it was, somebody is there.
                    asked = None;
                    self.answer(true);
                    self.set_busy(false);
                }
                wish = self.wishes.recv() => {
                    match wish {
                        Some(Wish::Check(sender)) => self.waiting.push(sender),
                        Some(Wish::LookAgain) => {}
                        None => {
                            connection.outgoing.finish().await;
                            return Err(Over);
                        }
                    }
                    if asked.is_none() {
                        self.set_busy(true);
                        last_question += 1;
                        connection.outgoing.send(Open::ping().message(last_question));
                        asked = Some(Instant::now());
                    }
                }
                () = async {
                    match too_late {
                        Some(end) => sleep_until(end).await,
                        None => std::future::pending().await,
                    }
                } => return Ok(true),
                _ = &mut connection.outgoing.writer => return Ok(true),
            }
        }
    }

    fn hear(&self, line: &[u8], rights: Rights) -> Result<(), serde_json::Error> {
        let message: Message = serde_json::from_slice(line)?;
        let params = message.params.map_or("null", RawValue::get);
        match message.method.as_deref() {
            Some("action") => {
                let change: ActionEnvelope = serde_json::from_str(params)?;
                if let Some(attention) = Attention::from_action(&change.action) {
                    self.tell(Watched::Attention(attention));
                }
            }
            Some(ADDRESSES_CHANGED) => {
                let params: AddressesChanged = serde_json::from_str(params)?;
                let device = self.way.device.clone();
                // Otherwise, nobody would find the other device any more.
                Known::new(&self.way.folder).later(move |known| {
                    known.update(&device, None, Some((rights, &params.addresses[..])))
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn tell(&self, news: Watched) {
        let _ = self.news.send(news);
    }

    fn answer(&mut self, is_connected: bool) {
        for sender in self.waiting.drain(..) {
            let _ = sender.send(is_connected);
        }
    }

    fn set_busy(&mut self, is_busy: bool) {
        if self.is_busy != is_busy {
            self.is_busy = is_busy;
            self.tell(Watched::Busy(is_busy));
        }
    }
}
