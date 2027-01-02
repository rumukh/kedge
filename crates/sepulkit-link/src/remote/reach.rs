//! Finds the way to another device.
//!
//! It can have several addresses: one at home, one in Tailscale, a name that only some networks
//! know. They change, and so does the network that this device is in. So all of them are tried side
//! by side, again and again. The first one that leads to the right key wins, and whatever else
//! answers doesn't matter.

use std::{
    collections::HashMap,
    fmt::Write,
    io,
    net::SocketAddr,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::{
    net::{TcpSocket, TcpStream, lookup_host},
    task::{JoinSet, spawn_blocking},
    time::{Instant, sleep_until, timeout},
};

use super::{
    address::Address,
    key::{DeviceId, DeviceKey, PublicKey},
    known::{Device, Known},
    pairing::Conversation,
    tls::{self, Binding, Purpose, Trouble},
};
use crate::{
    frugal::Frugal,
    pipe::{Counted, Stream},
};

/// Somebody is waiting for the connection, and a try costs next to nothing. Without a second one
/// every now and then, it could take minutes until a line is used that works again.
const LONGEST_PAUSE: Duration = Duration::from_secs(1);

/// A host that's being restarted is there again in a moment.
const FIRST_PAUSE: Duration = Duration::from_millis(50);

/// If a computer says at once that nobody listens, or if there's no way to it from here, another try
/// costs almost nothing. For the first minute, that's mostly because a host is being restarted, or
/// because this device is about to get into a network. So these tries don't wait for the next round.
const SHORT_PAUSE: Duration = Duration::from_millis(200);
const SOON: Duration = Duration::from_secs(60);

/// So many tries for the same address can be on their way at the same time. A new one only starts if
/// the last one takes long. Otherwise, the other device would see many that break off for no reason.
const MOST_TRIES: usize = 3;
const LONG_TRY: Duration = Duration::from_millis(500);

/// An address that hasn't answered for this long is as good as silent. The tries go on.
const LONG_SILENCE: Duration = Duration::from_secs(1);

/// The first address worked last time, so it has a head start of one round before the next one, and
/// so on. From this round on, all of them are tried, because the last one may be the only good one.
const LAST_START: usize = 3;

/// Some tests look whether nobody waits for these, and a busy computer can be slow.
const LONGEST_CONNECT: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 3 });
const LONGEST_HANDSHAKE: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 5 });

/// In bytes. What's in there can't be overtaken any more, and nobody knows whether it's still
/// waiting or on its way. The usual size could keep a slow line busy for half a minute.
pub const SEND_BUFFER: u32 = 256 * 1024;

/// Which device, and where everything about it is.
#[derive(Clone, Debug)]
pub struct Way {
    /// Sepulkit's folder on this device.
    pub folder: PathBuf,
    pub device: DeviceId,
}

/// Goes on until it has found the device.
pub struct Search {
    found: Pin<Box<dyn Future<Output = Stream> + Send>>,
    problem: Arc<Mutex<Option<String>>>,
}

impl Search {
    pub fn new(way: Way) -> Self {
        let problem = Arc::<Mutex<Option<String>>>::default();
        let tell = problem.clone();
        Self {
            found: Box::pin(search(way, move |text| {
                *tell.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
            })),
            problem,
        }
    }

    /// Nothing is lost if this is dropped before it's done. After that, the search is over.
    pub async fn found(&mut self) -> Stream {
        (&mut self.found).await
    }

    /// Why it hasn't been found yet, for the user. `None` if nothing has gone wrong so far.
    pub fn problem(&self) -> Option<String> {
        let problem = self.problem.lock();
        problem.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// The tries for one address that are on their way.
struct UnderWay {
    count: usize,
    /// When this has begun, and when the last one has started.
    since: Instant,
    last: Instant,
}

async fn search(way: Way, mut tell: impl FnMut(String)) -> Stream {
    let mut tries = JoinSet::new();
    let mut under_way: HashMap<Address, UnderWay> = HashMap::new();
    let mut misses: HashMap<Address, Miss> = HashMap::new();
    let mut pause = FIRST_PAUSE;
    let start = Instant::now();
    for round in 0_u32.. {
        // Each time from the file, because the user may have paired the two again or changed an
        // address.
        let loaded = load(&way).await;
        let next = Instant::now() + pause;
        pause = (pause * 2).min(LONGEST_PAUSE);
        match loaded {
            Ok((me, device)) => {
                for (address, it) in &under_way {
                    if it.count > 0 && it.since.elapsed() > LONG_SILENCE {
                        misses.entry(address.clone()).or_insert(Miss::Silence);
                    }
                }
                misses.retain(|address, _| device.addresses.contains(address));
                if !misses.is_empty() {
                    tell(describe(&device.name, misses.values()));
                }
                for (index, address) in device.addresses.iter().enumerate() {
                    let is_due = round as usize >= index.min(LAST_START);
                    let now = Instant::now();
                    let new = UnderWay {
                        count: 0,
                        since: now,
                        last: now,
                    };
                    let it = under_way.entry(address.clone()).or_insert(new);
                    let is_stuck = it.count < MOST_TRIES && now - it.last > LONG_TRY;
                    if is_due && (it.count == 0 || is_stuck) {
                        if it.count == 0 {
                            it.since = now;
                        }
                        it.count += 1;
                        it.last = now;
                        let (address, me, them) = (address.clone(), me.clone(), device.key);
                        let until = if start.elapsed() < SOON { next } else { now };
                        tries.spawn(async move {
                            let result = knock_until(until, &address, &me, them).await;
                            (address, result)
                        });
                    }
                }
            }
            Err(problem) => tell(problem),
        }
        loop {
            let done = tokio::select! {
                biased;
                Some(done) = tries.join_next() => done,
                () = sleep_until(next) => break,
            };
            // A try that has crashed is like one that didn't work.
            let Ok((address, result)) = done else {
                continue;
            };
            if let Some(it) = under_way.get_mut(&address) {
                it.count -= 1;
            }
            match result {
                Ok(stream) => {
                    let known = Known::new(&way.folder);
                    // The next time, it's the first one. If that can't be saved, it's only slower.
                    known.later(move |known| known.update(&way.device, Some(&address), None));
                    return stream;
                }
                Err(miss) => {
                    tracing::debug!(%address, ?miss, "a device wasn't there");
                    misses.insert(address, miss);
                }
            }
        }
    }
    unreachable!("nobody waits for four billion rounds")
}

async fn load(way: &Way) -> Result<(DeviceKey, Device), String> {
    let way = way.clone();
    let load = move || {
        let device = Known::new(&way.folder).get(&way.device);
        let device = device.map_err(|error| format!("Can't read the list of devices: {error}."))?;
        let device = device.ok_or("This device isn't paired with that one any more.")?;
        let key = DeviceKey::load(&way.folder);
        let key = key.map_err(|error| format!("Can't read the key of this device: {error}."))?;
        Ok((key, device))
    };
    let loaded = spawn_blocking(load).await;
    loaded.unwrap_or_else(|error| Err(error.to_string()))
}

/// Why an address doesn't lead to the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Miss {
    /// Nobody answers.
    Silence,
    /// Nobody knows this name.
    NoSuchName,
    /// There's no way from the network that this device is in.
    NoWay,
    /// The computer is there, but nobody listens.
    Closed,
    /// Something answers, but not the device we're looking for.
    Wrong(Trouble),
    /// The connection broke off.
    Broken,
}

/// Tries one address. If it works, the device has proved who it is.
pub async fn knock(address: &Address, me: &DeviceKey, them: PublicKey) -> Result<Stream, Miss> {
    let reached = reach(address, me, them, Purpose::Talk).await;
    reached.map(|(stream, _)| stream)
}

/// The same, but it goes on until then if another try costs almost nothing. That isn't true for a
/// name, because somebody has to look it up.
async fn knock_until(
    until: Instant,
    address: &Address,
    me: &DeviceKey,
    them: PublicKey,
) -> Result<Stream, Miss> {
    loop {
        let result = knock(address, me, them).await;
        let is_cheap = matches!(result, Err(Miss::Closed | Miss::NoWay)) && address.ip().is_some();
        let again = Instant::now() + SHORT_PAUSE;
        if !is_cheap || again >= until {
            return result;
        }
        sleep_until(again).await;
    }
}

/// The same with the keys that come from a code.
pub(super) async fn knock_with_code(
    address: &Address,
    me: &DeviceKey,
    them: PublicKey,
) -> Result<Conversation, Miss> {
    let (stream, binding) = reach(address, me, them, Purpose::Pair).await?;
    Ok(Conversation::new(stream, binding))
}

async fn reach(
    address: &Address,
    me: &DeviceKey,
    them: PublicKey,
    purpose: Purpose,
) -> Result<(Stream, Binding), Miss> {
    let stream = timeout(LONGEST_CONNECT, open(address)).await;
    let stream = Counted::new(Frugal::new(stream.map_err(|_| Miss::Silence)??));
    let traffic = stream.traffic.clone();
    let secure = timeout(LONGEST_HANDSHAKE, tls::connect(stream, me, them, purpose)).await;
    let secure = secure.map_err(|_| Miss::Silence)?;
    let secure = secure.map(|(stream, binding)| (Stream::with_traffic(stream, traffic), binding));
    secure.map_err(|error| {
        let trouble = tls::trouble(&error);
        trouble.map_or(Miss::Broken, Miss::Wrong)
    })
}

async fn open(address: &Address) -> Result<TcpStream, Miss> {
    let addresses: Vec<SocketAddr> = match address.ip() {
        Some(ip) => vec![(ip, address.port).into()],
        None => {
            let found = lookup_host((address.host.as_str(), address.port)).await;
            found.map_err(|_| Miss::NoSuchName)?.take(4).collect()
        }
    };
    let mut tries = JoinSet::new();
    for address in addresses {
        tries.spawn(connect(address));
    }
    let mut miss = Miss::NoSuchName;
    while let Some(done) = tries.join_next().await {
        match done {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => {
                use io::ErrorKind as Kind;
                miss = match error.kind() {
                    Kind::ConnectionRefused => Miss::Closed,
                    Kind::TimedOut => Miss::Silence,
                    Kind::NetworkUnreachable
                    | Kind::HostUnreachable
                    | Kind::NetworkDown
                    | Kind::AddrNotAvailable => Miss::NoWay,
                    _ => Miss::Broken,
                };
            }
            Err(_) => {}
        }
    }
    Err(miss)
}

async fn connect(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    // Without them, everything still works.
    let _ = socket.set_send_buffer_size(SEND_BUFFER);
    let _ = socket.set_nodelay(true);
    socket.connect(address).await
}

/// What the user should know about it, in whole sentences.
fn describe<'a>(name: &str, misses: impl Iterator<Item = &'a Miss> + Clone) -> String {
    let has = |wanted: &Miss| misses.clone().any(|miss| miss == wanted);
    let mut text = format!("Can't reach {name}. ");
    text.push_str(if has(&Miss::Closed) {
        "The computer is there, but Sepulkit doesn't answer. Maybe it's just starting."
    } else if has(&Miss::Wrong(Trouble::OtherProtocol)) {
        "It has another version of Sepulkit, and the two don't understand each other. Update the older \
         one."
    } else if has(&Miss::Wrong(Trouble::OtherKey)) {
        "Another device answers at its address. If it was set up again, pair the two again."
    } else if has(&Miss::Wrong(Trouble::NotSepulkit)) {
        "Something else than Sepulkit answers at its address."
    } else if misses.clone().all(|miss| *miss == Miss::NoWay) {
        "This computer isn't in a network that leads there."
    } else {
        "It doesn't answer. Maybe it's off, or one of the two isn't in the network."
    });
    text
}

/// For somebody who has just entered these addresses.
pub(super) fn describe_all(misses: &[(Address, Miss)]) -> String {
    let mut text = String::new();
    for (address, miss) in misses {
        let problem = match miss {
            Miss::Silence => format!(
                "doesn't answer. Is it in the same network, and does its firewall allow port {}?",
                address.port
            ),
            Miss::NoSuchName => "isn't a name that this computer knows.".into(),
            Miss::NoWay => "can't be reached from the network that this computer is in.".into(),
            Miss::Closed => {
                "is there, but it doesn't wait for a code. `sepulkit pair` shows a new \
                             one there."
                    .into()
            }
            Miss::Wrong(Trouble::OtherKey) => "shows another code, or this one is too old.".into(),
            Miss::Wrong(Trouble::OtherProtocol | Trouble::Refused | Trouble::Leaving) => {
                "doesn't wait for a code any more. `sepulkit pair` shows a new one there.".into()
            }
            Miss::Wrong(Trouble::NotSepulkit) => "answers, but that isn't Sepulkit.".into(),
            Miss::Broken => "has closed the connection.".into(),
        };
        let _ = writeln!(text, "{address} {problem}");
    }
    text.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio::{net::TcpListener, time::sleep};

    use super::*;
    use crate::{devices::Rights, remote::tls::Door};

    /// Nothing here takes this long, unless something is broken.
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A device that listens, and one that knows it.
    struct Pair {
        folder: tempfile::TempDir,
        server: DeviceKey,
        laptop: PublicKey,
    }

    impl Pair {
        fn new(addresses: Vec<Address>) -> (Self, Way) {
            let folder = tempfile::tempdir().unwrap();
            let (server, laptop) = (folder.path().join("server"), folder.path().join("laptop"));
            let load = |folder: &Path| {
                std::fs::create_dir(folder).unwrap();
                DeviceKey::load(folder).unwrap()
            };
            let (server, laptop_key) = (load(&server), load(&laptop).public());
            let device = Device {
                name: "server".into(),
                key: server.public(),
                rights: Rights::Full,
                addresses,
                last_seen: None,
            };
            let device = Known::new(&laptop).add(device).unwrap().id();
            let way = Way {
                folder: laptop,
                device,
            };
            let pair = Self {
                folder,
                server,
                laptop: laptop_key,
            };
            (pair, way)
        }

        /// Lets everybody in who has the right key.
        fn listen(&self, listener: TcpListener) {
            let (server, laptop) = (self.server.clone(), self.laptop);
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let door = |purpose| Door::new(&server, purpose, move |key| *key == laptop);
                    let _ = tls::accept(stream, |purpose| door(purpose).unwrap()).await;
                }
            });
        }
    }

    async fn listener() -> (TcpListener, Address) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, Address::new("127.0.0.1", port))
    }

    #[tokio::test]
    async fn one_good_address_is_enough() {
        let (wrong_key, one) = listener().await;
        let (other, _) = Pair::new(Vec::new());
        other.listen(wrong_key);
        // This one takes the connection and says nothing.
        let (_silent, two) = listener().await;
        let nobody = Address::new("no-such-name.invalid", 1);
        let (right, three) = listener().await;
        let all = vec![one, two, nobody, three.clone()];
        let (pair, way) = Pair::new(all);
        pair.listen(right);

        let start = Instant::now();
        Search::new(way.clone()).found().await;
        // Not after the time limit of any of the others.
        assert!(start.elapsed() < LONGEST_CONNECT);
        // The next time, it's the first one.
        let known = Known::new(&way.folder);
        while known.get(&way.device).unwrap().unwrap().addresses[0] != three {
            sleep(Duration::from_millis(5)).await;
        }
        drop(pair.folder);
    }

    #[tokio::test]
    async fn a_device_is_found_as_soon_as_its_there() {
        let (listener, address) = listener().await;
        let (pair, way) = Pair::new(vec![address]);
        let mut search = Search::new(way);
        let tries = async {
            for _ in 0..12 {
                drop(listener.accept().await.unwrap());
            }
        };
        let tries = async {
            tokio::select! { () = tries => {}, _ = search.found() => unreachable!("it isn't there") }
        };
        // There's one in each round. If the pauses went on growing, this would take more than a minute and a half.
        assert!(timeout(PATIENCE, tries).await.is_ok());
        let problem = search.problem().unwrap();
        assert!(problem.starts_with("Can't reach server."), "{problem}");

        pair.listen(listener);
        assert!(timeout(PATIENCE, search.found()).await.is_ok());
    }

    /// As if the host was just being restarted.
    #[tokio::test]
    async fn an_address_where_nobody_listens_is_tried_until_somebody_does() {
        // Other tests can take it in the meantime. macOS has no way to keep an address where nobody listens yet.
        let mut result = Ok(());
        for _ in 0..5 {
            result = try_until_somebody_listens().await;
            if result.is_ok() {
                break;
            }
        }
        result.unwrap();
    }

    async fn try_until_somebody_listens() -> Result<(), String> {
        let (gone, address) = listener().await;
        drop(gone);
        let (pair, way) = Pair::new(vec![address.clone()]);
        let me = DeviceKey::load(&way.folder).unwrap();
        let (them, now) = (pair.server.public(), Instant::now());
        let once = knock_until(now, &address, &me, them).await.err();
        if once != Some(Miss::Closed) {
            return Err(format!("{once:?} instead of a closed door"));
        }

        let later = now + Duration::from_secs(600);
        let there = (address.host.clone(), address.port);
        let trying = async move { knock_until(later, &address, &me, them).await.is_ok() };
        let trying = tokio::spawn(trying);
        sleep(Duration::from_millis(500)).await;
        let listener = TcpListener::bind(there).await;
        pair.listen(listener.map_err(|problem| problem.to_string())?);
        assert!(trying.await.unwrap());
        Ok(())
    }

    /// The server has many addresses, and maybe only the last one leads there from this network.
    #[tokio::test]
    async fn the_last_address_doesnt_have_to_wait_long() {
        let (mut visits, mut addresses) = (JoinSet::new(), Vec::new());
        for index in 0..12 {
            let (listener, address) = listener().await;
            addresses.push(address);
            visits.spawn(async move {
                let visitor = listener.accept().await.unwrap();
                (index, Instant::now(), visitor, listener)
            });
        }
        let (_pair, way) = Pair::new(addresses);
        let mut search = Search::new(way);
        let mut visits = tokio::select! {
            visits = visits.join_all() => visits,
            _ = search.found() => unreachable!("nobody answers"),
        };
        visits.sort_by_key(|(index, ..)| *index);
        // They all come in the same round. If each one had its own, there would be seven seconds in between.
        let between = visits[11].1.saturating_duration_since(visits[LAST_START].1);
        assert!(between < Duration::from_secs(5), "{between:?}");
    }

    /// The first try is still going on, but somebody wants to know why there's no connection.
    #[tokio::test]
    async fn an_address_that_says_nothing_is_soon_silent() {
        let (_silent, address) = listener().await;
        let (_pair, way) = Pair::new(vec![address]);
        let mut search = Search::new(way);
        let start = Instant::now();
        let problem = loop {
            let found = timeout(Duration::from_millis(50), search.found()).await;
            assert!(found.is_err());
            if let Some(problem) = search.problem() {
                break problem;
            }
        };
        assert!(start.elapsed() < LONGEST_HANDSHAKE, "that's a real miss");
        assert!(problem.contains("server. It doesn't answer."), "{problem}");
    }

    #[tokio::test]
    async fn a_new_address_counts_at_once() {
        let (gone, old) = listener().await;
        drop(gone);
        let (pair, way) = Pair::new(vec![old]);
        let mut search = Search::new(way.clone());
        assert!(
            timeout(Duration::from_millis(300), search.found())
                .await
                .is_err()
        );

        let (listener, new) = listener().await;
        pair.listen(listener);
        Known::new(&way.folder)
            .update(&way.device, Some(&new), None)
            .unwrap();
        let found = timeout(PATIENCE, search.found()).await;
        assert!(found.is_ok());
    }

    #[test]
    fn the_most_helpful_reason_counts() {
        let describe = |misses: &[Miss]| describe("server", misses.iter());
        let silent = describe(&[Miss::Silence, Miss::NoSuchName]);
        assert!(silent.contains("It doesn't answer."), "{silent}");
        let closed = describe(&[Miss::Silence, Miss::Closed]);
        assert!(closed.contains("Maybe it's just starting."), "{closed}");
        let other = describe(&[Miss::NoWay, Miss::Wrong(Trouble::OtherKey)]);
        assert!(other.contains("pair the two again"), "{other}");
        let nowhere = describe(&[Miss::NoWay, Miss::NoWay]);
        assert!(nowhere.contains("isn't in a network"), "{nowhere}");
    }
}
