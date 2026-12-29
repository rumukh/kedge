//! A second device, and a network between the two that breaks in all the ways in which real ones
//! do. Everything stays on this computer.

use std::{
    net::Ipv4Addr,
    pin::pin,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering},
    },
    time::Duration,
};

use sepulkit_link::{
    client::Target,
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    pipe::Stream,
    remote::{
        address::Address,
        key::{DeviceId, DeviceKey},
        known::Known,
        pairing::pair,
        reach::{Way, knock},
    },
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::{mpsc, watch},
    time::{Instant, sleep, sleep_until},
};

use crate::rig::{Follower, Rig, options};

/// A server with a host, and a laptop from which somebody works with it.
pub struct Pair {
    pub server: Rig,
    /// It has no host of its own.
    pub laptop: Rig,
    /// The only way from one to the other.
    pub line: Line,
    /// The server, as the laptop knows it. Its name there is `server`.
    pub way: Way,
}

impl Pair {
    pub async fn new() -> Self {
        Self::with_rights(Rights::Full).await
    }

    pub async fn with_rights(rights: Rights) -> Self {
        let (server, line) = server().await;
        server.start_host();
        Self::between(server, line, rights).await
    }

    /// The server needs a host already.
    pub async fn between(server: Rig, line: Line, rights: Rights) -> Self {
        Self::with_laptop(Rig::new(), server, line, rights).await
    }

    pub async fn with_laptop(laptop: Rig, server: Rig, line: Line, rights: Rights) -> Self {
        let id = introduce(&server, &line.address, &laptop, rights).await;
        let way = Way {
            folder: laptop.place.folder.clone(),
            device: id,
        };
        Self {
            server,
            laptop,
            line,
            way,
        }
    }

    pub fn target(&self) -> Target {
        Target::There(self.way.clone())
    }

    /// Somebody at the laptop.
    pub async fn client(&self) -> Follower {
        Follower::connect(options(self.target())).await
    }

    /// `sepulkit` on the laptop, for the sessions on the server.
    pub fn sepulkit(&self, arguments: &[&str]) -> Command {
        let mut command = self.laptop.sepulkit(&["--on", "server"]);
        command.args(arguments);
        command
    }

    /// A connection for somebody at the laptop who writes their messages by hand.
    pub async fn knock(&self) -> Stream {
        let folder = &self.laptop.place.folder;
        let me = DeviceKey::load(folder).unwrap();
        let server = Known::new(folder).get(&self.way.device).unwrap().unwrap();
        let stream = knock(&self.line.address, &me, server.key).await;
        stream.unwrap()
    }

    /// How the server knows the laptop.
    pub fn laptop_id(&self) -> DeviceId {
        let key = DeviceKey::load(&self.laptop.place.folder);
        key.unwrap().public().id()
    }
}

/// A device that others can only reach through the line. It has no host yet.
pub async fn server() -> (Rig, Line) {
    let server = Rig::new();
    let line = only_way_to(&server, json!({})).await;
    (server, line)
}

/// The same, with a supervisor.
pub async fn supervised_server() -> (Rig, Line) {
    let server = Rig::supervised();
    let line = only_way_to(&server, json!({})).await;
    (server, line)
}

/// Counts for hosts that start after this, together with these other settings.
pub async fn only_way_to(server: &Rig, settings: Value) -> Line {
    let port = free_port();
    let line = Line::to(port).await;
    listen(server, port, &line.address, settings);
    line
}

/// The same with nothing in between.
pub fn direct_way_to(server: &Rig) -> Address {
    let port = free_port();
    let address = Address::new("127.0.0.1", port);
    listen(server, port, &address, json!({}));
    address
}

pub fn settings_of(server: &Rig) -> Value {
    let settings = std::fs::read(server.place.folder.join("settings.json"));
    serde_json::from_slice(&settings.unwrap()).unwrap()
}

fn listen(server: &Rig, port: u16, address: &Address, mut settings: Value) {
    settings["network_address"] = json!("127.0.0.1");
    settings["network_port"] = json!(port);
    settings["network_announce"] = json!([address]);
    server.set(&settings);
}

/// The host opens it a moment later, and once more after each restart. So it mustn't be one that the
/// system gives to somebody else meanwhile, and those are all above 32,000.
pub fn free_port() -> u16 {
    static COUNT: AtomicU16 = AtomicU16::new(0);
    let start = (std::process::id() * 61 % 9_000) as u16;
    loop {
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let port = 21_000 + (start + count) % 9_000;
        if std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

/// Pairs the two like their users would, but without `sepulkit`.
pub async fn introduce(server: &Rig, address: &Address, laptop: &Rig, rights: Rights) -> DeviceId {
    let there = server.client().await;
    let params = StartPairing {
        channel: DEVICES.into(),
        rights,
    };
    let code: PairingCode = there.client.request(PAIR, params).await.unwrap();
    assert_eq!(code.addresses, [address.to_string()]);
    let folder = &laptop.place.folder;
    let addresses = std::slice::from_ref(address);
    let code = code.code.parse().unwrap();
    let device = pair(folder, addresses, &code, "laptop").await.unwrap();
    let id = device.id();
    Known::new(folder).rename(&id, "server").unwrap();
    id
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weather {
    Fine,
    /// Everything takes this long, and only so many bytes get through in a second.
    Slow(Duration, usize),
    /// Nothing gets through, and nobody hears about it. When it's over, everything that was on its
    /// way arrives.
    Gone,
}

/// By then, both sides have given up on a connection that was forgotten. What nobody has read in there
/// takes memory of the system, and on a Mac, a test that went on for hours has used that up.
const LONGEST_OBLIVION: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    /// Both sides hear that the connection is over.
    Cut,
    /// Nobody hears it. That's what happens if a router forgets a connection, or if a computer
    /// wakes up in another network. It counts for [`LONGEST_OBLIVION`].
    Forgotten,
    /// The next bytes arrive with a mistake in them.
    Garbled,
}

/// A network between two devices.
pub struct Line {
    /// Where the server can be reached.
    pub address: Address,
    weather: watch::Sender<Weather>,
    /// What happens to all connections that exist at that moment.
    fates: watch::Sender<Fate>,
    /// How often something has gone through it.
    passed: Arc<AtomicUsize>,
}

impl Line {
    async fn to(port: u16) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = Address::new("127.0.0.1", listener.local_addr().unwrap().port());
        let (weather, _) = watch::channel(Weather::Fine);
        let (fates, _) = watch::channel(Fate::Cut);
        let (weather_here, fates_here) = (weather.clone(), fates.clone());
        let passed = Arc::<AtomicUsize>::default();
        let passed_here = passed.clone();
        tokio::spawn(async move {
            loop {
                let (client, _) = listener.accept().await.unwrap();
                let (weather, fate) = (weather_here.subscribe(), fates_here.subscribe());
                tokio::spawn(connect(client, port, weather, fate, passed_here.clone()));
            }
        });
        Self {
            address,
            weather,
            fates,
            passed,
        }
    }

    /// How often something has gone through it, in one of the two directions. Each time would wake
    /// up a phone.
    pub fn passed(&self) -> usize {
        self.passed.load(Ordering::Relaxed)
    }

    pub fn set(&self, weather: Weather) {
        self.weather.send_replace(weather);
    }

    pub fn cut(&self) {
        self.fates.send_replace(Fate::Cut);
    }

    pub fn forget(&self) {
        self.fates.send_replace(Fate::Forgotten);
    }

    pub fn garble(&self) {
        self.fates.send_replace(Fate::Garbled);
    }
}

async fn connect(
    client: TcpStream,
    port: u16,
    mut weather: watch::Receiver<Weather>,
    mut fate: watch::Receiver<Fate>,
    passed: Arc<AtomicUsize>,
) {
    let _ = weather.wait_for(|it| *it != Weather::Gone).await;
    // If nobody listens there, the client hears it.
    let Ok(host) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await else {
        return;
    };
    let _ = (client.set_nodelay(true), host.set_nodelay(true));
    let (from_client, to_client) = client.into_split();
    let (from_host, to_host) = host.into_split();
    let garbles = Arc::new(AtomicBool::new(false));
    let passed_back = passed.clone();
    let there = pass_on(
        from_client,
        to_host,
        weather.clone(),
        garbles.clone(),
        passed,
    );
    let back = pass_on(from_host, to_client, weather, garbles.clone(), passed_back);
    let mut traffic = pin!(async {
        tokio::select! {
            () = there => {}
            () = back => {}
        }
    });
    loop {
        tokio::select! {
            () = &mut traffic => return,
            changed = fate.changed() => {
                if changed.is_err() {
                    return;
                }
                let fate = *fate.borrow_and_update();
                match fate {
                    Fate::Cut => return,
                    // Both ends stay open, so nobody hears of it.
                    Fate::Forgotten => return sleep(LONGEST_OBLIVION).await,
                    Fate::Garbled => garbles.store(true, Ordering::Relaxed),
                }
            }
        }
    }
}

async fn pass_on(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    mut weather: watch::Receiver<Weather>,
    garbles: Arc<AtomicBool>,
    passed: Arc<AtomicUsize>,
) {
    let (sender, mut under_way) = mpsc::channel::<(Instant, Vec<u8>)>(64);
    let read = async move {
        let mut buffer = vec![0; 16 * 1024];
        while let Ok(count @ 1..) = from.read(&mut buffer).await {
            let bytes = buffer[..count].to_vec();
            if sender.send((Instant::now(), bytes)).await.is_err() {
                return;
            }
        }
    };
    let write = async move {
        while let Some((at, mut bytes)) = under_way.recv().await {
            let now = weather.wait_for(|it| *it != Weather::Gone).await;
            let Ok(now) = now.map(|it| *it) else { return };
            if let Weather::Slow(delay, rate) = now {
                sleep_until(at + delay).await;
                sleep(Duration::from_secs_f64(bytes.len() as f64 / rate as f64)).await;
            }
            if garbles.swap(false, Ordering::Relaxed) {
                let middle = bytes.len() / 2;
                bytes[middle] ^= 1;
            }
            passed.fetch_add(1, Ordering::Relaxed);
            if to.write_all(&bytes).await.is_err() {
                return;
            }
        }
    };
    tokio::join!(read, write);
}
