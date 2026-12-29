//! Two devices with a real network between them, made of network namespaces of Linux: the kernel
//! sends real packets, loses them, and changes addresses.
//!
//! ```text
//! laptop 10.77.2.2 ---- 10.77.2.1 router 10.77.1.1 ---- 10.77.1.2 server
//! ```
//!
//! That needs root, so these only run if somebody asks for them:
//!
//! ```text
//! cargo test -p sepulkit-tests --test all --no-run
//! sudo target/debug/build/sepulkit-tests/…/all-… --ignored --nocapture network::
//! ```

use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    pin::pin,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use rustix::{
    process::{Pid, Signal, kill_process},
    thread::{LinkNameSpaceType, move_into_link_name_space},
};
use sepulkit_link::{
    client::{Event, Target},
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    extension::{HOST, STOP_HOST, StopHost},
    remote::{known::Known, pairing::pair, reach::Way},
};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use crate::rig::{Follower, Rig, Talk, eventually, is_complete, options, text};

const SERVER: &str = "10.77.1.2";
const LAPTOP: &str = "10.77.2.2";

/// A program that has to work.
fn run(program: &str, arguments: &str) {
    let output = Command::new(program)
        .args(arguments.split_whitespace())
        .output()
        .unwrap();
    assert!(output.status.success(), "{program} {arguments}: {output:?}");
}

fn ip(arguments: &str) {
    run("ip", arguments);
}

/// Three computers. This thread and all that it starts are on the laptop.
struct Network {
    laptop: String,
    router: String,
    server: String,
}

impl Network {
    fn enter() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = |of: &str| format!("sepulkit{}-{number}-{of}", std::process::id());
        let network = Self {
            laptop: name("laptop"),
            router: name("router"),
            server: name("server"),
        };
        let (laptop, router, server) = (&network.laptop, &network.router, &network.server);
        for name in [laptop, router, server] {
            ip(&format!("netns add {name}"));
            ip(&format!("-n {name} link set lo up"));
        }
        for (name, there, net, address) in [
            (laptop, "tolaptop", "10.77.2", LAPTOP),
            (server, "toserver", "10.77.1", SERVER),
        ] {
            ip(&format!(
                "link add eth0 netns {name} type veth peer name {there} netns {router}"
            ));
            // Otherwise, Linux passes large blocks on in one piece, and a slow line would be silent
            // for seconds in between. No real one is.
            for (name, device) in [(name, "eth0"), (router, there)] {
                ip(&format!("-n {name} link set {device} gso_max_segs 1"));
                ip(&format!(
                    "netns exec {name} ethtool -K {device} tso off gso off gro off"
                ));
            }
            ip(&format!("-n {name} addr add {address}/24 dev eth0"));
            ip(&format!("-n {router} addr add {net}.1/24 dev {there}"));
            ip(&format!("-n {name} link set eth0 up"));
            ip(&format!("-n {router} link set {there} up"));
            ip(&format!("-n {name} route add default via {net}.1"));
        }
        ip(&format!(
            "netns exec {router} sysctl -qw net.ipv4.ip_forward=1"
        ));
        let space = File::open(format!("/run/netns/{laptop}")).unwrap();
        let kind = Some(LinkNameSpaceType::Network);
        move_into_link_name_space(std::os::fd::AsFd::as_fd(&space), kind).unwrap();
        network
    }

    /// The cable between the router and the server. The laptop doesn't notice anything.
    fn plug(&self, is_in: bool) {
        let state = if is_in { "up" } else { "down" };
        ip(&format!("-n {} link set toserver {state}", self.router));
    }

    /// The Wi-Fi of the laptop.
    fn wifi(&self, is_on: bool) {
        let state = if is_on { "up" } else { "down" };
        ip(&format!("-n {} link set eth0 {state}", self.laptop));
        if is_on {
            // The kernel forgets it with the link.
            ip(&format!(
                "-n {} route replace default via 10.77.2.1",
                self.laptop
            ));
        }
    }

    /// Everything that goes through the router gets this treatment, in both directions.
    fn treat(&self, how: &str) {
        for device in ["tolaptop", "toserver"] {
            self.treat_way(device, how);
        }
    }

    /// The same in one direction.
    fn treat_way(&self, device: &str, how: &str) {
        let router = &self.router;
        run(
            "tc",
            &format!("-n {router} qdisc replace dev {device} root {how}"),
        );
    }

    fn give(&self, name: &str, address: &str) {
        ip(&format!("-n {name} addr add {address}/24 dev eth0"));
    }

    fn take(&self, name: &str, address: &str) {
        ip(&format!("-n {name} addr del {address}/24 dev eth0"));
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        for name in [&self.laptop, &self.router, &self.server] {
            let _ = Command::new("ip").args(["netns", "del", name]).output();
        }
    }
}

/// A paired server and laptop with this network.
struct World {
    server: Rig,
    laptop: Rig,
    way: Way,
    network: Network,
}

impl World {
    async fn new(network: Network) -> Self {
        let (server, laptop) = (Rig::new(), Rig::new());
        server.start_host_in(&network.server);
        let here = server.client().await;
        let params = StartPairing {
            channel: DEVICES.into(),
            rights: Rights::Full,
        };
        let code: PairingCode = here.client.request(PAIR, params).await.unwrap();
        assert_eq!(code.addresses[0], SERVER, "{:?}", code.addresses);
        let folder = laptop.place.folder.clone();
        let addresses = [code.addresses[0].parse().unwrap()];
        let device = pair(&folder, &addresses, &code.code.parse().unwrap(), "laptop").await;
        let device = device.unwrap().id();
        Known::new(&folder).rename(&device, "server").unwrap();
        Self {
            server,
            laptop,
            way: Way { folder, device },
            network,
        }
    }

    async fn client(&self) -> Follower {
        Follower::connect(options(Target::There(self.way.clone()))).await
    }

    fn known_addresses(&self) -> Vec<String> {
        let known = Known::new(&self.way.folder).get(&self.way.device);
        let addresses = known.unwrap().unwrap().addresses;
        addresses.iter().map(ToString::to_string).collect()
    }
}

/// Runs a test in a network of its own.
fn with_network<F: Future>(test: impl FnOnce(Network) -> F + Send + 'static) {
    // What the client on the laptop thinks, for whoever wants to understand a result.
    if std::env::var_os("SEPULKIT_SHOW_ROUNDS").is_some() {
        let log = tracing_subscriber::fmt().with_env_filter("sepulkit_link=debug");
        let _ = log.with_ansi(false).with_writer(std::io::stderr).try_init();
    }
    // The threads of the runtime are where the one that starts them is.
    let thread = std::thread::Builder::new().name("network".into());
    let done = thread.spawn(|| {
        let network = Network::enter();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(test(network));
    });
    if let Err(panic) = done.unwrap().join() {
        std::panic::resume_unwind(panic);
    }
}

/// Something that only works with a host that can be reached.
async fn use_it(client: &Follower) {
    let params = json!({ "channel": "ahp-root://" });
    let list = client.client.request::<Value>("listSessions", params);
    timeout(Duration::from_secs(60), list)
        .await
        .unwrap()
        .unwrap();
}

/// Prints the median, what 95% stay below and the longest. Returns the second.
fn sum_up(what: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |percent: usize| times[(times.len() * percent).div_ceil(100).max(1) - 1];
    println!(
        "{what:<50} median {:?}, 95% {:?}, longest {:?} ({} times)",
        at(50),
        at(95),
        at(100),
        times.len()
    );
    at(95)
}

const LIMIT: Duration = Duration::from_secs(2);

/// Breaks something for 1 to 10 s, 20 times. In the middle of it, the user asks for something.
/// Checks how long it takes until they get an answer, from the moment on when everything works.
async fn measure(client: &Follower, what: &str, off: impl Fn(), on: impl Fn()) {
    let mut times = Vec::new();
    for round in 0..20 {
        use_it(client).await;
        let outage = Duration::from_millis(1_000 + round * 731 % 9_000);
        off();
        sleep(outage / 2).await;
        let mut answer = std::pin::pin!(use_it(client));
        let early = timeout(outage / 2, &mut answer).await;
        assert!(early.is_err(), "it isn't broken at all");
        on();
        let start = Instant::now();
        answer.await;
        times.push(start.elapsed());
        if std::env::var_os("SEPULKIT_SHOW_ROUNDS").is_some() {
            println!("  out for {outage:?}: {:?}", start.elapsed());
        }
    }
    let most = sum_up(what, times);
    assert!(most < LIMIT, "{what}: {most:?}");
}

#[test]
#[ignore = "needs root"]
fn controls_work_again_soon_after_the_cable_was_out() {
    with_network(async |network| {
        let world = World::new(network).await;
        let client = world.client().await;
        let what = "the cable of the server is out for 1 to 10 s";
        let plug = |is_in| world.network.plug(is_in);
        measure(&client, what, || plug(false), || plug(true)).await;
    });
}

#[test]
#[ignore = "needs root"]
fn controls_work_again_soon_after_the_wifi_was_off() {
    with_network(async |network| {
        let world = World::new(network).await;
        let client = world.client().await;
        let what = "the laptop's Wi-Fi is off for 1 to 10 s";
        let wifi = |is_on| world.network.wifi(is_on);
        measure(&client, what, || wifi(false), || wifi(true)).await;
    });
}

#[test]
#[ignore = "needs root"]
fn controls_work_again_soon_after_the_host_was_killed() {
    with_network(async |network| {
        let world = World::new(network).await;
        let client = world.client().await;
        let what = "the host is killed, and the next one starts";
        let start = || world.server.start_host_in(&world.network.server);
        measure(&client, what, || world.server.kill_host(), start).await;
    });
}

/// Somebody wants the host to end, and then the network fails in one direction. First, nobody hears
/// the wish, so nobody may say that it's done. Then, nobody hears the answer, and only the next host
/// can give it. That one stays.
#[test]
#[ignore = "needs root"]
fn a_host_ends_despite_an_outage_and_the_next_one_stays() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut client = world.client().await;
        for (way, has_heard) in [("toserver", false), ("tolaptop", true)] {
            use_it(&client).await;
            let last = |it: &Follower| {
                it.events.iter().rev().find_map(|event| match event {
                    Event::Connected { host, .. } => Some(host.identity.instance),
                    _ => None,
                })
            };
            let params = StopHost {
                channel: HOST.into(),
                instance: Some(client.until("the host", last).await),
            };
            world.network.treat_way(way, "netem loss 100%");
            let mut stopped = pin!(client.client.request::<Value>(STOP_HOST, params));
            let early = timeout(Duration::from_secs(8), &mut stopped).await;
            assert!(early.is_err(), "nobody can know that");
            assert_eq!(world.server.has_host(), !has_heard);
            if has_heard {
                world.server.start_host_in(&world.network.server);
            }
            world.network.treat_way(way, "netem loss 0%");
            let start = Instant::now();
            let stopped = timeout(Duration::from_secs(20), stopped).await;
            stopped.expect("nobody answers").unwrap();
            println!("{way} lost everything: clear after {:?}", start.elapsed());
            if !has_heard {
                assert_eq!(world.server.wait_for_end(), Some(0));
                world.server.start_host_in(&world.network.server);
            }
        }
        use_it(&client).await;
        assert!(world.server.has_host());
    });
}

/// The laptop is in another network, and the old connection is dead without a word.
#[test]
#[ignore = "needs root"]
fn another_network_only_takes_a_moment() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut client = world.client().await;
        let talk = client.new_session(&world.server).await;
        let mut times = Vec::new();
        for round in 0..20 {
            let (old, new) = match round % 2 {
                0 => (LAPTOP, "10.77.2.3"),
                _ => ("10.77.2.3", LAPTOP),
            };
            world.network.take(&world.network.laptop, old);
            world.network.give(&world.network.laptop, new);
            ip(&format!(
                "-n {} route replace default via 10.77.2.1",
                world.network.laptop
            ));
            let start = Instant::now();
            assert!(is_complete(&client.ask(&talk, "Still there?").await));
            times.push(start.elapsed());
        }
        // It takes a moment of silence until somebody notices.
        let limit = LIMIT + Duration::from_secs(3);
        assert!(sum_up("from an address to another one", times) < limit);
    });
}

/// The router at home gives the server another address. It tells its devices while the old one
/// still works.
#[test]
#[ignore = "needs root"]
fn a_server_that_moves_is_found_again() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut client = world.client().await;
        let talk = client.new_session(&world.server).await;
        let new = "10.77.1.77";
        assert!(!world.known_addresses().contains(&new.to_owned()));
        world.network.give(&world.network.server, new);
        eventually("the new address", || async {
            world
                .known_addresses()
                .contains(&new.to_owned())
                .then_some(())
        })
        .await;
        world.network.take(&world.network.server, SERVER);
        // The kernel removes the route with the address.
        ip(&format!(
            "-n {} route replace default via 10.77.1.1",
            world.network.server
        ));
        let start = Instant::now();
        assert!(is_complete(&client.ask(&talk, "Where are you?").await));
        println!("found again after {:?}", start.elapsed());
        assert_eq!(world.known_addresses()[0], new);
    });
}

#[test]
#[ignore = "needs root"]
fn a_bad_line_loses_nothing() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut client = world.client().await;
        let talk = client.new_session(&world.server).await;
        for how in [
            "netem delay 80ms 30ms loss 5%",
            "netem delay 150ms 50ms loss 15% corrupt 1% duplicate 5% reorder 10%",
            "netem delay 300ms rate 300kbit",
        ] {
            world.network.treat(how);
            let lost = client.events.len();
            let mut times = Vec::new();
            // Which packets get lost is a matter of luck, so this takes many of them.
            for number in 0..100 {
                let start = Instant::now();
                let answer = client.ask(&talk, &format!("number {number}")).await;
                assert_eq!(
                    text(&answer),
                    format!("Deterministic echo: number {number}")
                );
                times.push(start.elapsed());
            }
            let is_lost = |event: &&Event| matches!(event, Event::Lost { .. });
            let lost = client.events[lost..].iter().filter(is_lost).count();
            sum_up(&format!("{how}: a prompt and its answer"), times);
            println!("  the connection was lost {lost} times");
        }
        assert_eq!(world.server.requests().len(), 300);
        assert_eq!(client.chat(&talk).turns.len(), 300);
    });
}

/// A large message takes longer than anybody waits for an answer. That's no reason to give up, and
/// others don't notice it.
#[test]
#[ignore = "needs root"]
fn a_slow_line_is_slow_but_not_dead() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut client = world.client().await;
        let talk = client.new_session(&world.server).await;
        let mut local = world.server.client().await;
        local.open(&talk, None).await;
        for (what, how, count) in [
            (
                "1.5 MB with 1 Mbit/s",
                "netem delay 60ms rate 1mbit",
                70_000,
            ),
            // What's left of a mobile contract at the end of the month.
            (
                "65 KB with 64 kbit/s",
                "netem delay 100ms rate 64kbit",
                3_000,
            ),
        ] {
            world.network.treat(how);
            let events = client.events.len();
            let long = "All work and no play. ".repeat(count);
            let start = Instant::now();
            let sending = client.ask(&talk, &long);
            let mut others = Vec::new();
            let work = async {
                loop {
                    let start = Instant::now();
                    use_it(&local).await;
                    others.push(start.elapsed());
                    sleep(Duration::from_millis(100)).await;
                }
            };
            let turn = tokio::select! {
                turn = sending => turn,
                () = work => unreachable!(),
            };
            assert!(is_complete(&turn));
            println!("{what}, there and back: {:?}", start.elapsed());
            let slowest = sum_up("  a local client meanwhile", others);
            assert!(slowest < Duration::from_millis(200));
            let is_lost = |event: &&Event| matches!(event, Event::Lost { .. });
            let lost = client.events[events..].iter().filter(is_lost).count();
            println!("  the connection was lost {lost} times");
            assert_eq!(lost, 0);
        }
        assert_eq!(world.server.requests().len(), 2);
    });
}

/// While a client receives something this long, it has nothing to say for longer than the host waits
/// for a sign of life.
#[test]
#[ignore = "needs root, and takes two minutes"]
fn a_long_talk_opens_over_a_slow_line() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut local = world.server.client().await;
        let talk = local.new_session(&world.server).await;
        // The model would only get a part of a longer prompt.
        let long = "All work and no play. ".repeat(1_000);
        for _ in 0..20 {
            assert!(is_complete(&local.ask(&talk, &long).await));
        }
        let mut client = world.client().await;
        world.network.treat("netem delay 100ms rate 64kbit");
        let start = Instant::now();
        client.open(&talk, Some(20)).await;
        let took = start.elapsed();
        println!("900 KB with 64 kbit/s: {took:?}");
        assert!(took > Duration::from_secs(95), "that was too easy");
        assert!(took < Duration::from_secs(150), "it had to begin again");
        let texts = |it: &Follower| it.chat(&talk).turns.iter().map(text).collect::<Vec<_>>();
        assert_eq!(texts(&client).len(), 20);
        assert_eq!(texts(&client), texts(&local));
        let is_lost = |event: &Event| matches!(event, Event::Lost { .. });
        assert!(!client.events.iter().any(is_lost));
    });
}

/// A process that's stopped is as good as a computer that sleeps. Meanwhile, the server gives up on
/// it, and the network has forgotten the connection.
#[test]
#[ignore = "needs root, and takes two minutes"]
fn a_laptop_that_has_slept_works_at_once() {
    with_network(async |network| {
        let world = World::new(network).await;
        let mut other = world.client().await;
        let talk: Talk = other.new_session(&world.server).await;
        let id = talk.session.trim_start_matches("ahp-session:/");
        let mut command = world.laptop.sepulkit(&["--on", "server", "open", id]);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut sleeper = Sleeper::new(command.spawn().unwrap());
        sleeper.ask("first");
        for (seconds, is_forgotten) in [(5, false), (10, true), (100, false), (100, true)] {
            sleeper.stop();
            if is_forgotten {
                // Whatever the server says at the end never arrives.
                world.network.plug(false);
            }
            sleep(Duration::from_secs(seconds)).await;
            world.network.plug(true);
            sleep(Duration::from_millis(500)).await;
            sleeper.wake();
            let start = Instant::now();
            sleeper.ask(&format!("after {seconds} s"));
            let time = start.elapsed();
            println!("slept {seconds} s, the network forgot it: {is_forgotten}: {time:?}");
            assert!(time < LIMIT, "{time:?}");
        }
        drop(other);
    });
}

struct Sleeper {
    process: Child,
    out: std::sync::mpsc::Receiver<String>,
}

impl Sleeper {
    fn new(mut process: Child) -> Self {
        let lines = BufReader::new(process.stdout.take().unwrap()).lines();
        let (sender, out) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                let _ = sender.send(line);
            }
        });
        Self { process, out }
    }

    fn signal(&self, signal: Signal) {
        let pid = Pid::from_raw(self.process.id().try_into().unwrap()).unwrap();
        kill_process(pid, signal).unwrap();
    }

    fn stop(&self) {
        self.signal(Signal::STOP);
    }

    fn wake(&self) {
        self.signal(Signal::CONT);
    }

    fn ask(&mut self, text: &str) {
        let input = self.process.stdin.as_mut().unwrap();
        writeln!(input, "{text}").unwrap();
        let answer = format!("Deterministic echo: {text}");
        let patience = Duration::from_secs(60);
        while self.out.recv_timeout(patience).unwrap() != answer {}
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Many addresses hold on to the door without saying who they are.
#[test]
#[ignore = "needs root"]
fn a_crowd_at_the_door_keeps_nobody_out() {
    with_network(async |network| {
        let world = World::new(network).await;
        let client = world.client().await;
        let mut crowd = Vec::new();
        for last in 100..150 {
            let address = format!("10.77.2.{last}");
            world.network.give(&world.network.laptop, &address);
            for _ in 0..4 {
                let socket =
                    socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None);
                let socket = socket.unwrap();
                let from: std::net::SocketAddr = format!("{address}:0").parse().unwrap();
                socket.bind(&from.into()).unwrap();
                let to: std::net::SocketAddr = format!("{SERVER}:7373").parse().unwrap();
                socket.connect(&to.into()).unwrap();
                crowd.push(TcpStream::from(socket));
            }
        }
        let start = Instant::now();
        let newcomer = world.client().await;
        use_it(&newcomer).await;
        use_it(&client).await;
        println!(
            "a second connection next to {} strangers: {:?}",
            crowd.len(),
            start.elapsed()
        );
        assert!(start.elapsed() < LIMIT);
    });
}
