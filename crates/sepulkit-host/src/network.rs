//! The door for other devices.
//!
//! The host only listens while there's somebody to wait for: a device that's paired, or one that's
//! being paired. It speaks nothing but TLS, and it reads nothing of what a visitor wants before
//! they've proved who they are, see `sepulkit_link::remote::tls`. Web pages can't do that, and neither
//! can anyone else.
//!
//! Until then, a visitor is a [stranger](Strangers). Strangers can't do much, but they could do it
//! very often. So there are limits for all of them together, and tighter ones for each address.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use sepulkit_link::{
    attention::ATTENTION,
    devices::{Network, PairingCode, Rights},
    extension::{self, ADDRESSES_CHANGED, AddressesChanged},
    frugal::Frugal,
    pipe::{Counted, Stream},
    remote::{
        address::{Address, PORT, is_private},
        pairing::{Conversation, Reply, own_name},
        reach::SEND_BUFFER,
        tls::{self, Door, Purpose},
    },
};
use socket2::{Domain, Protocol, SockRef, Socket, Type};
use tokio::{
    net::{TcpListener, TcpStream},
    runtime::Handle,
    task::spawn_blocking,
    time::{MissedTickBehavior, interval, sleep, timeout},
};

use crate::{
    connection::{self, Who},
    devices::Asker,
    host::Host,
    rpc::Fault,
    settings::Settings,
    take_back::take_back,
};

/// How long a stranger may take to prove who they are.
const LONGEST_HANDSHAKE: Duration = Duration::from_secs(10);

/// So many strangers can be at the door at the same time, and so many of them with one address.
const MOST_STRANGERS: usize = 32;
const MOST_FROM_ONE: usize = 8;

/// So many of them can fail within this time. After that, they have to wait.
const MOST_FAILURES: usize = 100;
const MOST_FAILURES_OF_ONE: usize = 30;
const FORGET_FAILURE: Duration = Duration::from_secs(10);

/// Where one of the user's devices has come from before, there's so much more room. A device tries
/// several ways at once and gives up all but one, and to the host, those have failed.
const FOR_FRIENDS: usize = 10;

/// How long to wait before trying again to listen.
const PAUSE: Duration = Duration::from_secs(5);

/// How long somebody who wants to pair a device waits until the host listens.
const LONGEST_START: Duration = Duration::from_secs(5);

/// How often to look for codes that are too old, and for new addresses.
const ROUND: Duration = Duration::from_secs(5);
const ROUNDS_PER_LOOK: u32 = 6;

/// Listens as long as somebody is wanted, until the host ends.
pub async fn listen(host: Arc<Host>) {
    let mut wanted = host.devices.wanted.subscribe();
    let strangers = Strangers::with_friends(host.devices.addresses());
    loop {
        tokio::select! {
            is_wanted = wanted.wait_for(|wanted| *wanted) => {
                if is_wanted.is_err() {
                    return;
                }
            }
            () = host.stop.cancelled() => return,
        }
        let listener = match bind(&host.settings) {
            Ok(listener) => listener,
            Err(error) => {
                let problem = describe(&error, &host.settings);
                tracing::warn!(%error, "other devices can't connect");
                let network = Network {
                    port: None,
                    problem: Some(problem),
                };
                host.devices.set_network(&host.hub, network);
                tokio::select! {
                    () = sleep(PAUSE) => {}
                    // The next one who wants to pair a device shouldn't hear of an old problem.
                    _ = wanted.wait_for(|wanted| !wanted) => {
                        host.devices.set_network(&host.hub, Network::default());
                    }
                    () = host.stop.cancelled() => return,
                }
                continue;
            }
        };
        let port = listener.local_addr().map(|address| address.port());
        let port = port.unwrap_or(PORT);
        tracing::info!(port, "other devices can connect");
        let network = Network {
            port: Some(port),
            problem: None,
        };
        host.devices.set_network(&host.hub, network);
        let answers = receive(&host, &listener, &strangers, port);
        tokio::select! {
            () = answers => {}
            _ = wanted.wait_for(|wanted| !wanted) => tracing::info!("no device is wanted any more"),
            () = host.stop.cancelled() => return,
        }
        drop(listener);
        host.devices.set_network(&host.hub, Network::default());
    }
}

fn bind(settings: &Settings) -> io::Result<TcpListener> {
    let port = settings.network_port.unwrap_or(PORT);
    match settings.network_address {
        Some(address) => bind_to((address, port).into()),
        // One socket for both kinds of addresses. Not every system has the new ones.
        None => bind_to((Ipv6Addr::UNSPECIFIED, port).into())
            .or_else(|_| bind_to((Ipv4Addr::UNSPECIFIED, port).into())),
    }
}

fn bind_to(address: SocketAddr) -> io::Result<TcpListener> {
    let domain = Domain::for_address(address);
    let socket = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
    if address.is_ipv6() {
        socket.set_only_v6(!address.ip().is_unspecified())?;
    }
    // Otherwise, a host that's restarted would have to wait for the connections of the last one.
    // On Windows, that's always so, and this means something else.
    #[cfg(unix)]
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    socket.listen(128)?;
    TcpListener::from_std(socket.into())
}

/// For the user.
fn describe(error: &io::Error, settings: &Settings) -> String {
    let port = settings.network_port.unwrap_or(PORT);
    match (error.kind(), settings.network_address) {
        (io::ErrorKind::AddrInUse, _) => format!(
            "Another program uses the port {port}. Put `\"network_port\": {}` into settings.json, \
             and restart the host.",
            port.saturating_add(1)
        ),
        (io::ErrorKind::AddrNotAvailable, Some(address)) => {
            format!("This computer doesn't have the address {address} at the moment.")
        }
        _ => format!("Other devices can't connect: {error}."),
    }
}

async fn receive(host: &Arc<Host>, listener: &TcpListener, strangers: &Strangers, port: u16) {
    let me = host.devices.key();
    let devices = host.devices.clone();
    let door = Door::new(me, Purpose::Talk, move |key| devices.standing(key));
    let door = match door {
        Ok(door) => door,
        Err(error) => {
            tracing::error!(%error, "other devices can't connect");
            return sleep(PAUSE).await;
        }
    };
    let mut rounds = interval(ROUND);
    rounds.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut round = 0_u32;
    let mut addresses = Vec::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, from)) => {
                    let from = from.ip().to_canonical();
                    if !is_private(from) && !host.settings.network_public {
                        continue;
                    }
                    let Some(stranger) = strangers.let_in(from) else {
                        tracing::debug!(%from, "there are too many strangers");
                        continue;
                    };
                    let (host, front) = (host.clone(), Handle::current());
                    // Finding out who somebody is takes some arithmetic, and those who are already
                    // here shouldn't notice.
                    let work = host.work.clone();
                    work.spawn(meet(host, front, stream, stranger, door.clone(), port));
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't accept a device");
                    sleep(Duration::from_millis(100)).await;
                }
            },
            _ = rounds.tick() => {
                host.devices.look_at_clock(&host.hub);
                if round.is_multiple_of(ROUNDS_PER_LOOK) {
                    let new = addresses_of(host, port).await;
                    if !addresses.is_empty() && addresses != new {
                        let addresses = new.clone();
                        let changed = AddressesChanged { addresses };
                        for channel in [extension::HOST, ATTENTION] {
                            host.hub.notify(channel, ADDRESSES_CHANGED, &changed);
                        }
                    }
                    addresses = new;
                }
                round = round.wrapping_add(1);
            }
        }
    }
}

/// Finds out who a stranger is. `front` is where clients are served.
async fn meet(
    host: Arc<Host>,
    front: Handle,
    stream: TcpStream,
    stranger: Stranger,
    door: Door,
    port: u16,
) {
    let from = stranger.from.to_string();
    let _ = stream.set_nodelay(true);
    let _ = SockRef::from(&stream).set_send_buffer_size(SEND_BUFFER as usize);
    let stream = Counted::new(Frugal::new(stream));
    let traffic = stream.traffic.clone();
    let devices = host.devices.clone();
    let door = |purpose| match purpose {
        Purpose::Talk => door,
        Purpose::Pair => devices.pairing_door().unwrap_or(door),
    };
    let visitor = match timeout(LONGEST_HANDSHAKE, tls::accept(stream, door)).await {
        Ok(Ok(visitor)) => visitor,
        Ok(Err(error)) => return tracing::debug!(from, %error, "turned a stranger away"),
        Err(_) => return tracing::debug!(from, "a stranger took too long"),
    };
    stranger.is_a_friend();
    let stream = Stream::with_traffic(visitor.stream, traffic.clone());
    if visitor.purpose == Purpose::Pair {
        let answer = async |introduction| {
            let addresses = addresses_of(&host, port).await;
            let (hub, from, code) = (host.hub.clone(), from.clone(), visitor.key);
            let introduce = move || devices.introduce(&hub, code, &introduction, &from, addresses);
            let introduced = spawn_blocking(introduce).await;
            let (reply, lost) = introduced.unwrap_or_else(|_| {
                let problem = "The host couldn't do this. Its log says more.";
                (Reply::Refused(problem.into()), None)
            });
            if let Some(lost) = lost {
                let host = host.clone();
                let work = host.work.clone();
                work.spawn(async move { take_back(&host, lost).await });
            }
            reply
        };
        let conversation = Conversation::new(stream, visitor.binding);
        let paired = conversation.answer(host.devices.key(), answer);
        match timeout(LONGEST_HANDSHAKE, paired).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(from, %error, "couldn't pair a device"),
            Err(_) => tracing::warn!(from, "a device took too long to introduce itself"),
        }
    } else if let Some(visit) = devices.admit(&host.hub, visitor.key, &from, traffic) {
        let ends = connection::over_network(stream, visit.rights);
        front.spawn(connection::serve(host, ends, Who::Device(visit)));
    }
}

/// Makes a code, and waits until the host listens.
pub async fn start_pairing(
    host: &Arc<Host>,
    rights: Rights,
    asker: Asker,
) -> Result<PairingCode, Fault> {
    let mut code = host.devices.start_pairing(&host.hub, rights, asker)?;
    let start = Instant::now();
    let port = loop {
        let network = host.devices.shown.get().network;
        if let Some(port) = network.port {
            break port;
        }
        if network.problem.is_some() || start.elapsed() > LONGEST_START {
            host.devices.stop_pairing(&host.hub, &code.id);
            let problem = "The host can't listen for other devices. Its log says more.";
            return Err(Fault::internal(network.problem.unwrap_or(problem.into())));
        }
        sleep(Duration::from_millis(10)).await;
    };
    let addresses = addresses_of(host, port).await;
    code.addresses = addresses.iter().map(Address::to_string).collect();
    Ok(code)
}

/// Where other devices can reach this one at the moment.
pub async fn addresses_of(host: &Arc<Host>, port: u16) -> Vec<Address> {
    let host = host.clone();
    let look = spawn_blocking(move || own_addresses(&host.settings, port));
    look.await.unwrap_or_default()
}

/// The one that most likely works comes first, and names come last. Blocks for a moment.
fn own_addresses(settings: &Settings, port: u16) -> Vec<Address> {
    if !settings.network_announce.is_empty() {
        return settings.network_announce.clone();
    }
    if let Some(only) = settings.network_address.filter(|it| !it.is_unspecified()) {
        return vec![Address::new(only, port)];
    }
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    let usual = usual_address();
    let ranked = interfaces.iter().filter_map(|interface| {
        let ip = interface.ip();
        let rank = rank(&interface.name, ip, settings.network_public)?;
        Some((rank, Some(ip) != usual, ip))
    });
    let mut ranked: Vec<_> = ranked.collect();
    ranked.sort();
    let addresses = ranked.into_iter().map(|(_, _, ip)| Address::new(ip, port));
    // Many networks know their computers by name, and that stays the same when the address changes.
    let name = own_name();
    let names = [name.clone(), format!("{name}.local")];
    let names = names.iter().filter_map(|name| name.parse::<Address>().ok());
    let names = names.map(|name| Address::new(name.host, port));
    addresses.chain(names).collect()
}

/// The address with which this computer goes to the internet. Nothing is sent for this.
fn usual_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Nobody has this address. It's only for documentation.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    socket.local_addr().ok().map(|address| address.ip())
}

/// How likely it is that another device can use an address. Less is better, and `None` means that it
/// can't.
fn rank(interface: &str, ip: IpAddr, is_public: bool) -> Option<u8> {
    // Networks that only exist inside of this computer, for containers and virtual machines.
    const INSIDE: [&str; 13] = [
        "br-",
        "cali",
        "cni",
        "docker",
        "flannel",
        "lxc",
        "lxd",
        "podman",
        "vbox",
        "vethernet",
        "veth",
        "virbr",
        "vmnet",
    ];
    let interface = interface.to_lowercase();
    if INSIDE.iter().any(|name| interface.starts_with(name)) {
        return None;
    }
    match ip {
        IpAddr::V4(ip) if ip.is_loopback() || ip.is_link_local() => None,
        IpAddr::V4(ip) if ip.is_private() => Some(0),
        // Tailscale. It works from everywhere, but only if the other device has it, too.
        IpAddr::V4(ip) if is_private(ip.into()) => Some(1),
        IpAddr::V6(ip) if ip.is_unique_local() => Some(2),
        IpAddr::V6(ip) if ip.is_loopback() || ip.is_unicast_link_local() => None,
        _ => is_public.then_some(3),
    }
}

/// Everybody who hasn't proved who they are yet.
#[derive(Clone, Default)]
struct Strangers(Arc<Mutex<Crowd>>);

#[derive(Default)]
struct Crowd {
    /// Those at the door.
    here: HashMap<IpAddr, usize>,
    /// Those that couldn't prove it, in the order in which they left.
    failures: VecDeque<(Instant, IpAddr)>,
    /// Addresses from which a device has come that belongs here. If there's a crowd at the door,
    /// they still get in.
    friends: HashSet<IpAddr>,
}

/// Counts as a stranger until this is dropped.
struct Stranger {
    strangers: Strangers,
    from: IpAddr,
    is_friend: AtomicBool,
}

impl Strangers {
    /// Those that have been here before the last start of the host still count.
    fn with_friends(addresses: Vec<IpAddr>) -> Self {
        let friends = addresses.into_iter().map(network_of).collect();
        Self(Arc::new(Mutex::new(Crowd {
            friends,
            ..Crowd::default()
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Crowd> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if there are too many already.
    fn let_in(&self, from: IpAddr) -> Option<Stranger> {
        let network = network_of(from);
        let mut crowd = self.lock();
        let is_old = |(at, _): &mut (Instant, IpAddr)| at.elapsed() > FORGET_FAILURE;
        while crowd.failures.pop_front_if(is_old).is_some() {}
        let of_one = crowd.failures.iter().filter(|(_, it)| *it == network);
        let failures_of_one = of_one.count();
        let here_from_one = crowd.here.get(&network).copied().unwrap_or_default();
        let is_friend = crowd.friends.contains(&network);
        let is_crowded = crowd.here.values().sum::<usize>() >= MOST_STRANGERS
            || crowd.failures.len() >= MOST_FAILURES;
        let room = if is_friend { FOR_FRIENDS } else { 1 };
        if here_from_one >= MOST_FROM_ONE * room
            || failures_of_one >= MOST_FAILURES_OF_ONE * room
            || is_crowded && !is_friend
        {
            return None;
        }
        *crowd.here.entry(network).or_default() += 1;
        Some(Stranger {
            strangers: self.clone(),
            from,
            is_friend: false.into(),
        })
    }
}

impl Stranger {
    fn is_a_friend(&self) {
        self.is_friend.store(true, Ordering::Relaxed);
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        let network = network_of(self.from);
        let mut crowd = self.strangers.lock();
        if let Some(count) = crowd.here.get_mut(&network) {
            *count -= 1;
            if *count == 0 {
                crowd.here.remove(&network);
            }
        }
        if *self.is_friend.get_mut() {
            crowd.friends.insert(network);
        } else {
            crowd.failures.push_back((Instant::now(), network));
        }
    }
}

/// With IPv6, a single computer can have as many addresses as it wants, but the first half of them
/// is always the same.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() >> 64 << 64).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_crowd_of_strangers_keeps_no_friend_out() {
        let strangers = Strangers::default();
        let friend = strangers.let_in(ip("10.0.0.2")).unwrap();
        friend.is_a_friend();
        drop(friend);

        // One of them can't take all the places.
        let from = |last: usize| ip(&format!("10.0.1.{last}"));
        let mut crowd: Vec<_> = (0..20).map_while(|_| strangers.let_in(from(1))).collect();
        assert_eq!(crowd.len(), MOST_FROM_ONE);
        // All of them together can, but not those of a friend.
        crowd.extend((2..60).map_while(|last| strangers.let_in(from(last))));
        assert_eq!(crowd.len(), MOST_STRANGERS);
        assert!(strangers.let_in(from(77)).is_none());
        assert!(strangers.let_in(ip("10.0.0.2")).is_some());
        crowd.clear();
        assert!(strangers.let_in(from(77)).is_some());
    }

    #[test]
    fn nobody_can_fail_all_the_time() {
        // One of the user's devices was here before the last start of the host.
        let strangers = Strangers::with_friends(vec![ip("10.1.0.1")]);
        let try_it = |from: &str| strangers.let_in(ip(from)).is_some();
        // It can't get around the limit with other addresses of its own.
        let tries = (0..100)
            .filter(|it| try_it(&format!("fd00::1:2:3:{it}")))
            .count();
        assert_eq!(tries, MOST_FAILURES_OF_ONE);
        assert!(try_it("fd00:1::1"), "others can still try");
        let tries = (0..250)
            .filter(|it| try_it(&format!("10.0.0.{it}")))
            .count();
        assert_eq!(tries, MOST_FAILURES - MOST_FAILURES_OF_ONE - 1);

        // The user's device has more room, but not all of it.
        let tries = (0..1_000).filter(|_| try_it("10.1.0.1")).count();
        assert_eq!(tries, MOST_FAILURES_OF_ONE * FOR_FRIENDS);
    }

    #[test]
    fn the_most_likely_address_comes_first() {
        let rank = |name: &str, address: &str| rank(name, ip(address), false);
        let lan = rank("eth0", "192.168.1.20").unwrap();
        let tailscale = rank("tailscale0", "100.101.102.103").unwrap();
        assert!(lan < tailscale);
        assert!(tailscale < rank("tailscale0", "fd7a:115c:a1e0::7").unwrap());
        for (name, address) in [
            ("lo", "127.0.0.1"),
            ("docker0", "172.17.0.1"),
            ("vEthernet (WSL (Hyper-V firewall))", "172.20.0.1"),
            ("eth0", "169.254.3.4"),
            ("eth0", "fe80::1"),
            ("eth0", "203.0.113.7"),
        ] {
            assert_eq!(rank(name, address), None, "{name} {address}");
        }

        let settings = Settings {
            network_address: Some(ip("127.0.0.1")),
            ..Settings::default()
        };
        let own = own_addresses(&settings, 7400);
        assert_eq!(own, [Address::new("127.0.0.1", 7400)]);
    }
}
