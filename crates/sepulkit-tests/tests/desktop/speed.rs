//! How long people wait. These are measurements, not tests:
//!
//! ```text
//! cargo test --release -p sepulkit-tests --test desktop -- measure
//! ```
//!
//! With `SEPULKIT_DEVICE=gone` or `SEPULKIT_DEVICE=slow`, there's another device with as many sessions, and
//! that's what the network to it is like. Then the numbers should be the same.
//!
//! They end when the window has painted. On the hidden desktop, nobody can see when Windows'
//! compositor shows that. On a screen, it's one or two refreshes later, see
//! `docs/gates/typing-streaming.md`. How long something takes depends on what else the computer
//! does, so the load is printed, too.

use std::{
    cell::Cell,
    collections::VecDeque,
    env, fs,
    path::Path,
    process::Command,
    rc::Rc,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use gpui_kit::App;
use sepulkit_desktop::{
    host::News,
    sessions::By,
    view::{app::after_paint, hosts::Changed, pane::Pane},
};
use sepulkit_link::devices::Rights;
use sepulkit_tests::{
    hosts,
    script::{Step, prompt},
};
use serde_json::json;
use tokio::{
    runtime::{self, Runtime},
    sync::mpsc::{UnboundedReceiver, unbounded_channel},
    time::sleep,
};

use crate::{
    copilot::{Copilot, Log},
    desktop,
    driver::{Driver, Part, Times, play},
    pair::{Line, Weather, introduce, only_way_to},
    rig::{HOST, Rig},
    tests::is_called,
    windows,
};

/// The size of the largest session, in MB.
const LARGE: usize = 800;
/// How many sessions there are, and how many of them have more than a few words.
pub const COUNT: u128 = 300;
const ORDINARY: u128 = 40;

/// For a quick look, `SEPULKIT_LARGE=20` makes the largest session smaller.
fn large() -> usize {
    let large = env::var("SEPULKIT_LARGE").ok();
    large.map_or(LARGE, |large| large.parse().unwrap())
}

/// Without a host yet.
pub fn write_sessions() -> (Rig, Copilot) {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    let start = Instant::now();
    for number in 1..=COUNT {
        write_session(&copilot, &rig, number);
    }
    println!("{COUNT} sessions are written after {:.1?}", start.elapsed());
    (rig, copilot)
}

pub fn measure() {
    let (rig, _copilot) = write_sessions();
    rig.start_host();
    let _server = env::var("SEPULKIT_DEVICE").map(|network| Server::new(&rig, &network));
    let load = Load::new();
    // The app has to start another host when one was killed.
    let host = [("SEPULKIT_HOST", HOST.as_ref())];
    Part::start_with(&rig, "measure", &host).finish_within(Duration::from_secs(3_600));
    starting(&rig);
    println!("{}", load.said());
}

/// Another device that the app knows, with a bad network on the way there.
struct Server {
    _rig: Rig,
    _copilot: Copilot,
    _line: Line,
    _runtime: Runtime,
}

impl Server {
    fn new(laptop: &Rig, network: &str) -> Self {
        let copilot = Copilot::new();
        let rig = Rig::with_copilot(copilot.home());
        for number in 1..=COUNT {
            // They're older than the ones here. So whoever goes down the list from the top doesn't
            // come to one that nobody can open.
            let mut log = new_log(&copilot, &rig, number, &format!("Elsewhere {number}"));
            write_turns(&mut log, 2, 1, "a line");
        }
        let runtime = runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let line = runtime.block_on(async {
            let line = only_way_to(&rig, json!({})).await;
            rig.start_host();
            introduce(&rig, &line.address, laptop, Rights::Full).await;
            let client = rig.client().await;
            while client.list().await.len() as u128 != COUNT {
                sleep(Duration::from_millis(100)).await;
            }
            line
        });
        // Once, everything was fine, so the app remembers the sessions.
        Part::start(laptop, "devices/remember").finish();
        line.set(match network {
            "gone" => Weather::Gone,
            "slow" => Weather::Slow(Duration::from_millis(300), 100_000),
            _ => panic!("SEPULKIT_DEVICE is `gone` or `slow`"),
        });
        println!("there's another device, and it's {network}");
        Self {
            _rig: rig,
            _copilot: copilot,
            _line: line,
            _runtime: runtime,
        }
    }
}

/// How much of all cores was in use.
pub struct Load(windows::Cores);

impl Load {
    pub fn new() -> Self {
        Self(windows::cores())
    }

    pub fn said(&self) -> String {
        let now = windows::cores();
        let (idle, all) = (now.idle - self.0.idle, now.all - self.0.all);
        let used = 100.0 - 100.0 * idle.as_secs_f64() / all.as_secs_f64();
        format!("meanwhile, the computer was busy for {used:.0} %")
    }
}

/// From the start of the program until the user can type. The large session is on the screen,
/// because it was the last time.
fn starting(rig: &Rig) {
    const STEP: &str = "start: ";
    let log = rig.place.logs().join("desktop.log");
    let mut steps: Vec<(String, Vec<Duration>)> = Vec::new();
    for _ in 0..30 {
        let _ = fs::remove_file(&log);
        let mut app = Command::new(env!("CARGO_BIN_EXE_sepulkit-test-desktop"))
            .envs(rig.environment())
            .env("SEPULKIT_LOG", "sepulkit_desktop=debug")
            .spawn()
            .unwrap();
        let read = || fs::read_to_string(&log).unwrap_or_default();
        crate::rig::wait_until("a frame with the chat", || {
            read().contains("the first chat")
        });
        windows::close(windows::of(app.id()).unwrap());
        app.wait().unwrap();
        for line in read().lines() {
            let Some((_, step)) = line.split_once(STEP) else {
                continue;
            };
            let (name, time) = step.trim_end_matches(" ms").rsplit_once(" after ").unwrap();
            let time = Duration::from_millis(time.parse().unwrap());
            match steps.iter_mut().find(|(step, _)| step == name) {
                Some((_, times)) => times.push(time),
                None => steps.push((name.to_owned(), vec![time])),
            }
        }
    }
    for (step, times) in steps {
        sum_up(&format!("start: {step}"), times);
    }
}

/// The higher the number, the later the session was started.
pub fn new_log(copilot: &Copilot, rig: &Rig, number: u128, name: &str) -> Log {
    let mut log = copilot.session(number);
    log.model = "scripted-large";
    let about = format!(
        "id: {}\ncwd: {}\nclient_name: github/cli\nname: {name}\n",
        log.id,
        rig.project().display()
    );
    fs::write(log.folder.join("workspace.yaml"), about).unwrap();
    log.add(
        "session.model_change",
        json!({ "newModel": "scripted-large" }),
    );
    log
}

fn write_session(copilot: &Copilot, rig: &Rig, number: u128) {
    let mut log = new_log(copilot, rig, 1_000 + number, &format!("Session {number}"));
    let line = "crates/sepulkit-desktop/src/view/pane.rs:42: let position = self.position(cx);\n";
    match number {
        // It's the newest, so it's at the top of the list.
        COUNT => write_turns(
            &mut log,
            400,
            50,
            &line.repeat(large() * 1_000_000 / 20_000 / line.len()),
        ),
        _ if number > COUNT - ORDINARY => write_turns(&mut log, 30, 12, &line.repeat(60)),
        _ => write_turns(&mut log, 2, 1, line),
    }
}

pub fn write_turns(log: &mut Log, turns: usize, calls: usize, output: &str) {
    let answer = "The position is saved **twice**, once in the frame and once in the pane.\n\n\
                  - `Frame::save` writes it at the end.\n- `Pane::place` knows it all the time.\n\n\
                  ```rust\nfn place(&self) -> Option<Position> {\n    self.transcript.position()\n\
                  }\n```\n\nSo the second one is enough.";
    for turn in 0..turns {
        log.prompt(&format!("Where is the position saved, and why? ({turn})"));
        for call in 0..calls {
            let id = format!("{turn}-{call}");
            log.call(
                &id,
                "powershell",
                json!({ "command": "rg position crates" }),
            );
            log.result(&id, output);
        }
        log.reply(answer);
    }
}

pub fn print_head() {
    println!(
        "{:<52} {:>7} {:>7} {:>7} {:>7}",
        "in milliseconds", "median", "95%", "99%", "longest"
    );
}

pub fn sum_up(what: &str, mut times: Vec<Duration>) {
    times.sort();
    if times.is_empty() {
        return println!("{what:<52} never");
    }
    let at = |percent: usize| times[(times.len() * percent / 100).min(times.len() - 1)];
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    println!(
        "{what:<52} {:>7.1} {:>7.1} {:>7.1} {:>7.1}   ({} times)",
        ms(at(50)),
        ms(at(95)),
        ms(at(99)),
        ms(at(100)),
        times.len()
    );
}

pub fn play_measure() {
    play(async |app: &mut Driver| {
        app.patience = Duration::from_secs(900);
        app.until_it("all sessions", |frame, cx| {
            frame.hosts().read(cx).here().sessions.iter().count() as u128 == COUNT
        })
        .await;
        let start = Instant::now();
        let hosts = app.hosts();
        let link = app.window(|_, cx| hosts.read(cx).here().link.clone());
        link.look_for_sessions().await.unwrap();
        println!("they are imported after {:.1?}", start.elapsed());
        print_head();
        // Otherwise, a project only shows a few of its sessions.
        let list = app.list();
        app.window(|_, cx| list.update(cx, |list, cx| list.group_by(By::Time, cx)));
        opening(app, &format!("Session {COUNT}"), "the session with 800 MB").await;
        switching(app).await;
        typing(app).await;
        finding(app).await;
        restarting(app).await;
        idle(app).await;
        app.press("ctrl-k");
        app.write(&format!("Session {COUNT}"));
        app.press("enter");
        app.wait(Duration::from_secs(1)).await;
    });
}

/// Opens one session after the other. Each comes from the host's disk. The one with this title is
/// `what`, and it isn't like the others.
pub async fn opening(app: &mut Driver, title: &str, what: &str) {
    let (frames, chats) = (Times::default(), Times::default());
    let start = Rc::new(Cell::new(Instant::now()));
    let heard = {
        let (start, chats) = (start.clone(), chats.clone());
        let hosts = app.hosts();
        app.window(|window, cx| {
            window.subscribe(&hosts, cx, move |_, changed: &Changed, window, _| {
                if let News::Opened(_) = changed.news {
                    let (start, chats) = (start.get(), chats.clone());
                    after_paint(window, move || chats.borrow_mut().push(start.elapsed()));
                }
            })
        })
    };
    let open = async |app: &mut Driver, keys: &'static str| {
        let count = chats.borrow().len();
        start.set(Instant::now());
        app.time(keys, &frames);
        while chats.borrow().len() == count {
            assert!(start.get().elapsed() < Duration::from_secs(60), "no chat");
            app.wait(Duration::from_millis(2)).await;
        }
        app.wait(Duration::from_millis(60)).await;
    };
    // The first one is large, and it's opened again when it isn't in the window any more.
    let (mut large, mut images) = (Vec::new(), Vec::new());
    for _ in 0..8 {
        app.press("ctrl-k");
        app.write(title);
        open(app, "enter").await;
        large.push(chats.borrow_mut().pop().unwrap());
        app.until_all_images().await;
        images.push(start.get().elapsed());
        app.wait(Duration::from_millis(500)).await;
        for _ in 0..14 {
            open(app, "ctrl-pagedown").await;
        }
    }
    drop(heard);
    sum_up(&format!("opening {what}"), large);
    if title.contains("images") {
        // The wait of 60 ms in between isn't for that.
        let wait = Duration::from_millis(60);
        let images = images.into_iter().map(|time| time.saturating_sub(wait));
        sum_up("until its images are there, too", images.collect());
    }
    sum_up("opening any other session", chats.take());
    sum_up(
        "until the window shows that something happens",
        frames.take(),
    );
}

/// Goes back and forth between sessions that are open already.
async fn switching(app: &mut Driver) {
    let times = Times::default();
    for round in 0..12 {
        for _ in 0..10 {
            let keys = if round % 2 == 0 {
                "ctrl-pageup"
            } else {
                "ctrl-pagedown"
            };
            app.time(keys, &times);
            app.wait(Duration::from_millis(80)).await;
        }
    }
    sum_up("switching between open sessions", times.take());
    let times = Times::default();
    app.press("ctrl-k");
    app.write(&format!("Session {COUNT}"));
    app.press("enter");
    app.wait(Duration::from_secs(1)).await;
    for _ in 0..60 {
        app.time("ctrl-tab", &times);
        app.wait(Duration::from_millis(80)).await;
    }
    sum_up("switching between 800 MB and another one", times.take());
}

async fn typing(app: &mut Driver) {
    app.until_pane("the large session", |pane, cx| {
        is_called(pane, &format!("Session {COUNT}"), cx)
    })
    .await;
    type_during_reply(app, "from a key to the window, while a reply comes in").await;
}

/// Types while a reply comes in. The keys come from another thread, as from a keyboard.
pub async fn type_during_reply(app: &mut Driver, what: &str) {
    let words = "Some words of a reply that goes on for quite a while, with `code` in it. ";
    let reply = format!("{}\n\n", words.repeat(8)).repeat(60);
    type_during(app, what, reply).await;
}

pub async fn type_during(app: &mut Driver, what: &str, reply: String) {
    app.until_editor().await;
    let reply = Step {
        say: reply,
        pieces: 4_000,
        pause: 8,
        ..Step::default()
    };
    app.send(&prompt("Write a lot", &[reply])).await;
    app.until_chat("the reply", |chat| {
        let turn = chat.active_turn.as_ref();
        turn.is_some_and(|turn| !turn.response_parts.is_empty())
    })
    .await;
    // Each is in here before Windows has the key.
    let sent: Arc<Mutex<VecDeque<Instant>>> = Arc::default();
    let times = Times::default();
    let editor = app.look(|pane, _| pane.editor.clone());
    let heard = {
        let (sent, times) = (sent.clone(), times.clone());
        app.window(|window, cx| {
            window.subscribe(&editor, cx, move |_, event, window, _| {
                if let sepulkit_editor::Event::Changed = event
                    && let Some(start) = sent.lock().unwrap().pop_front()
                {
                    let times = times.clone();
                    after_paint(window, move || times.borrow_mut().push(start.elapsed()));
                }
            })
        })
    };
    let (window, stop) = (
        app.window(|window, _| desktop::handle(window) as isize),
        Instant::now() + Duration::from_secs(25),
    );
    let keyboard = thread::spawn(move || {
        let mut random = 7_u64;
        while Instant::now() < stop {
            random = random.wrapping_mul(6_364_136_223_846_793_005) + 1;
            thread::sleep(Duration::from_millis(45 + (random >> 58)));
            sent.lock().unwrap().push_back(Instant::now());
            windows::press(window, b'X');
        }
    });
    let (clock, mut asks) = ask_until(stop);
    let mut waits = Vec::new();
    while let Some(asked) = asks.recv().await {
        waits.push(asked.elapsed());
    }
    clock.join().unwrap();
    keyboard.join().unwrap();
    app.wait(Duration::from_millis(200)).await;
    drop(heard);
    app.picture("typing");
    sum_up(what, times.take());
    sum_up("until the UI thread has time for something else", waits);
    app.press("ctrl-shift-backspace");
    app.until_chat("the end", |chat| chat.active_turn.is_none())
        .await;
}

/// Asks all the time. Whoever holds up the UI thread also holds up the answers.
fn ask_until(stop: Instant) -> (JoinHandle<()>, UnboundedReceiver<Instant>) {
    let (asked, asks) = unbounded_channel();
    let clock = thread::spawn(move || {
        while Instant::now() < stop {
            thread::sleep(Duration::from_millis(3));
            let _ = asked.send(Instant::now());
        }
    });
    (clock, asks)
}

/// Looks for a text in the whole session on the screen. At the start, only its end is there, and most
/// of the keys come while the rest is loaded.
async fn finding(app: &mut Driver) {
    let is_looking = |pane: &Pane, cx: &App| {
        let transcript = pane.transcript().map(|it| it.read(cx));
        let found = transcript.and_then(|transcript| transcript.found());
        found.is_none_or(|found| found.is_looking)
    };
    let memory = || windows::used(std::process::id()).memory as f64 / 1e6;
    let before = memory();
    let (clock, mut asks) = ask_until(Instant::now() + Duration::from_secs(30));
    let (times, waits) = (Times::default(), Times::default());
    let answers = waits.clone();
    let answering = app.window(|_, cx| {
        cx.spawn(async move |_| {
            while let Some(asked) = asks.recv().await {
                answers.borrow_mut().push(asked.elapsed());
            }
        })
    });
    app.press("ctrl-f");
    app.write("p");
    let start = Instant::now();
    let keys = ["o", "s", "i", "t", "i", "o", "n"].iter();
    let keys = keys.chain(&["backspace"; 7]).cycle();
    let mut complete = None;
    for key in keys.take(300) {
        app.time(key, &times);
        app.wait(Duration::from_millis(60)).await;
        if complete.is_none() && !app.look(is_looking) {
            complete = Some((start.elapsed(), times.borrow().len()));
        }
    }
    let (time, keys) = complete.expect("a complete search");
    println!("everything is searched after {time:.1?}");
    let mut times = times.take();
    sum_up(
        "a key in the field, once everything is there",
        times.split_off(keys),
    );
    sum_up("a key in the field before that", times);
    let times = Times::default();
    for _ in 0..100 {
        app.time("enter", &times);
        app.wait(Duration::from_millis(60)).await;
    }
    sum_up("going to the next place", times.take());
    answering.await;
    clock.join().unwrap();
    sum_up("until the UI thread has time meanwhile", waits.take());
    app.picture("found");
    app.press("escape");
    app.wait(Duration::from_secs(1)).await;
    let after = memory();
    println!("the app needed {before:.0} MB before, and {after:.0} MB after that");
}

pub fn host() -> u32 {
    let folder = env::var_os("SEPULKIT_FOLDER").unwrap();
    hosts::newest(Path::new(&folder)).unwrap()
}

/// Ends the host as if it had crashed. The app starts another one.
async fn restarting(app: &mut Driver) {
    let (mut connected, mut answered) = (Vec::new(), Vec::new());
    let session = app.look(|pane, _| pane.key.session.clone());
    let is_connected =
        |app: &Driver| app.frame_now(|frame, cx| frame.hosts().read(cx).here().is_connected());
    for _ in 0..10 {
        let start = Instant::now();
        let folder = env::var_os("SEPULKIT_FOLDER").unwrap();
        hosts::kill_newest(Path::new(&folder), Path::new(HOST));
        while is_connected(app) {
            app.wait(Duration::from_millis(1)).await;
        }
        while !is_connected(app) {
            app.wait(Duration::from_millis(1)).await;
        }
        connected.push(start.elapsed());
        // The host has to save this before it answers.
        let hosts = app.hosts();
        let link = app.window(|_, cx| hosts.read(cx).here().link.clone());
        link.mark_read(&session, true).await.unwrap();
        answered.push(start.elapsed());
        app.wait(Duration::from_secs(2)).await;
    }
    sum_up("from the end of the host to a connection", connected);
    sum_up("from the end of the host to an answer", answered);
}

async fn idle(app: &mut Driver) {
    const TIME: Duration = Duration::from_secs(20);
    app.wait(TIME).await;
    let processes = [("app", std::process::id()), ("host", host())];
    let before = processes.map(|(_, process)| windows::used(process));
    app.wait(TIME).await;
    for ((name, process), before) in processes.into_iter().zip(before) {
        let after = windows::used(process);
        let share = (after.time - before.time).as_secs_f64() / TIME.as_secs_f64();
        println!(
            "idle, the {name} needs {} MB and {:.1} % of a core",
            after.memory / 1_000_000,
            share * 100.0
        );
    }
}
