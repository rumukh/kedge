//! The app for Android as people install it, on an emulator. The tests use it like somebody with a
//! finger: they look for words on the screen and tap on them.
//!
//! They need an emulator where the app is installed, so they only run if somebody wants it, see
//! `docs/android.md`.

use std::{
    ffi::OsStr,
    io::{self, Write as _},
    panic::Location,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio, exit},
    sync::{
        Mutex, PoisonError,
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread::{self, sleep},
    time::{Duration, Instant},
};

use sepulkit_link::{
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    remote::address::Address,
};
use sepulkit_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    allow_all::risky,
    cli::sepulkit,
    pair::{self, Line, Weather},
    phone::server_with_kit,
    rig::{Follower, Rig, Talk, hide_window, output_of},
};

/// What Android calls the app.
const APP: &str = "io.github.rumukh.sepulkit";

/// This is how an emulator reaches the computer that it runs on.
const COMPUTER: &str = "10.0.2.2";

/// An emulator in CI can take its time.
const PATIENCE: Duration = Duration::from_secs(90);

/// Whoever tidies up or writes a report may have a phone that doesn't answer any more.
const LITTLE_PATIENCE: Duration = Duration::from_secs(30);

/// Most tours take a minute.
const LONGEST_TOUR: Duration = Duration::from_secs(600);

/// What has happened in this tour until now, and when. There's only one phone, so there's only one tour at a
/// time.
static STEPS: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

fn note(step: impl Into<String>) {
    let (now, step) = (Instant::now(), step.into());
    let mut steps = STEPS.lock().unwrap_or_else(PoisonError::into_inner);
    match steps.last_mut() {
        // Whoever waits for something looks for it again and again.
        Some((at, last)) if *last == step => *at = now,
        _ => steps.push((now, step)),
    }
}

/// The last steps, one in each line.
fn steps() -> String {
    let steps = STEPS.lock().unwrap_or_else(PoisonError::into_inner);
    let start = steps.first().map_or_else(Instant::now, |(at, _)| *at);
    let line = |at: Instant, step: &str| format!("{:6.1} s  {step}\n", (at - start).as_secs_f32());
    let last = steps[steps.len().saturating_sub(30)..].iter();
    let last: String = last.map(|(at, step)| line(*at, step)).collect();
    last + &line(Instant::now(), "now")
}

/// No tour goes on for longer. Everything in there has a limit of its own. But if something is missing one,
/// the whole job would be cancelled after an hour, and nobody would learn why.
///
/// Has to be the first thing in a tour, so that it's the last one that goes.
struct Limit {
    /// When this is gone, the tour is over.
    _tour: Sender<()>,
}

impl Limit {
    #[track_caller]
    fn new() -> Self {
        let place = Location::caller();
        STEPS.lock().unwrap_or_else(PoisonError::into_inner).clear();
        note("the tour begins");
        let (tour, end) = channel::<()>();
        thread::spawn(move || {
            if end.recv_timeout(LONGEST_TOUR) != Err(RecvTimeoutError::Timeout) {
                return;
            }
            // What a test prints with `eprintln!` only comes out when it ends.
            let mut out = io::stderr();
            let _ = write!(out, "\n{place}: this tour hangs.\n{}", steps());
            let _ = writeln!(out, "{}", Phone::from_env().report());
            exit(1);
        });
        Self { _tour: tour }
    }
}

struct Phone {
    name: String,
}

/// Something on the screen that has words.
#[derive(Clone, Debug)]
struct Node {
    /// What it says, or what it says to somebody who can't see it.
    text: String,
    middle: (i32, i32),
    is_enabled: bool,
}

impl Phone {
    fn from_env() -> Self {
        let name = std::env::var("SEPULKIT_PHONE").expect("SEPULKIT_PHONE says which emulator");
        // Somebody's own phone may be connected to this computer, too.
        assert!(name.starts_with("emulator-"), "{name} isn't an emulator");
        Self { name }
    }

    /// With an app that nobody has used yet.
    fn with_new_app(_: &Limit) -> Self {
        let phone = Self::from_env();
        // The last test may have ended in the middle of something.
        phone.shell(["cmd", "statusbar", "collapse"]);
        phone.shell(["pm", "clear", APP]);
        phone.start();
        phone
    }

    fn adb<S: AsRef<OsStr>>(&self, arguments: impl IntoIterator<Item = S>) -> String {
        let output = self.try_adb(PATIENCE, arguments);
        let output = output.unwrap_or_else(|problem| panic!("{problem}"));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Some commands wait for something that may never happen. The error says which one that was.
    fn try_adb<S: AsRef<OsStr>>(
        &self,
        time: Duration,
        arguments: impl IntoIterator<Item = S>,
    ) -> Result<Output, String> {
        let name = format!("adb{}", std::env::consts::EXE_SUFFIX);
        let folder = std::env::var_os("ANDROID_HOME").map(PathBuf::from);
        let program = folder.map(|folder| folder.join("platform-tools").join(&name));
        let mut command = Command::new(program.unwrap_or_else(|| (&name).into()));
        command.args(["-s", &self.name]).args(arguments);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_window(&mut command);
        let words = command.get_args().skip(2).map(OsStr::to_string_lossy);
        let words = words.collect::<Vec<_>>().join(" ");
        // What somebody types can be a code for pairing.
        let words = words.split_inclusive(" text ").next().unwrap_or_default();
        note(words);
        let adb = command.spawn();
        let adb =
            adb.map_err(|error| format!("no adb, which is a part of Android's SDK: {error}"))?;
        output_of(Path::new(&name), adb, time).map_err(|problem| {
            let problem = format!("`adb {words}` doesn't end: {problem}");
            note(&*problem);
            problem
        })
    }

    fn shell<const N: usize>(&self, arguments: [&str; N]) -> String {
        self.adb(["shell"].into_iter().chain(arguments))
    }

    /// Runs all of them, also if one doesn't end. A test that has failed already can't fail once more.
    fn tidy_up(&self, commands: &[&[&str]]) {
        let run = |command: &&[&str]| {
            let arguments = ["shell"].iter().chain(*command);
            self.try_adb(LITTLE_PATIENCE, arguments).err()
        };
        let problems: Vec<_> = commands.iter().filter_map(run).collect();
        let is_fine = problems.is_empty() || thread::panicking();
        assert!(is_fine, "{}", problems.join("\n"));
    }

    /// An answer for a report. The error says why there's none.
    fn ask<const N: usize>(&self, arguments: [&str; N]) -> Result<String, String> {
        let output = self.try_adb(LITTLE_PATIENCE, arguments)?;
        let [answer, problem] = [output.stdout, output.stderr];
        match answer.trim_ascii().is_empty() {
            true => Err(String::from_utf8_lossy(&problem).trim().to_owned()),
            false => Ok(String::from_utf8_lossy(&answer).into_owned()),
        }
    }

    fn start(&self) {
        let activity = format!("{APP}/.MainActivity");
        self.shell(["am", "start", "-W", "-n", &activity]);
    }

    /// The user has already said yes to what Android asks when the app wants to work in the
    /// background.
    fn allow_everything(&self) {
        let notifications = "android.permission.POST_NOTIFICATIONS";
        self.shell(["pm", "grant", APP, notifications]);
        let app = format!("+{APP}");
        self.shell(["cmd", "deviceidle", "whitelist", &app]);
    }

    /// The app doesn't get as much of the battery as it likes any more.
    fn save_battery(&self) {
        let app = format!("-{APP}");
        self.shell(["cmd", "deviceidle", "whitelist", &app]);
    }

    /// Another version of the app takes its place. For Android, it doesn't matter that it's the same.
    fn update_app(&self) {
        let path = self.shell(["pm", "path", APP]);
        let path = path.trim().strip_prefix("package:").unwrap();
        let answer = self.shell(["pm", "install", "-r", path]);
        assert!(answer.contains("Success"), "{answer}");
    }

    /// The alarm of the app goes off.
    fn wake_app(&self) {
        let receiver = format!("{APP}/.WakeUp");
        self.shell(["su", "0", "am", "broadcast", "-a", "check", "-n", &receiver]);
    }

    /// Android ends the app from one moment to the next, because it needs the memory for something
    /// more important.
    fn kill_app(&self) {
        let process = self.shell(["pidof", APP]);
        self.shell(["su", "0", "kill", "-9", process.trim()]);
    }

    /// The texts of its notifications.
    fn notices(&self) -> Vec<String> {
        let all = self.shell(["dumpsys", "notification", "--noredact"]);
        texts_of(&all, APP)
    }

    fn wait_for_notice(&self, words: &str) {
        self.wait_for_notices(|notices| notices.iter().any(|text| text == words));
    }

    fn wait_for_notices(&self, is_it: impl Fn(&[String]) -> bool) {
        let start = Instant::now();
        loop {
            let notices = self.notices();
            if is_it(&notices) {
                return;
            }
            assert!(
                start.elapsed() < PATIENCE,
                "waited too long. There's only {notices:?}"
            );
            sleep(Duration::from_millis(300));
        }
    }

    /// Waits until its notifications are about exactly these.
    fn wait_for_questions(&self, names: &[&str]) {
        let mut expected: Vec<_> = names.iter().map(|name| question(name)).collect();
        expected.sort();
        self.wait_for_notices(|notices| {
            let asks = notices.iter().filter(|text| text.starts_with("Needs"));
            let mut asks: Vec<_> = asks.cloned().collect();
            asks.sort();
            asks == expected
        });
    }

    /// An emulator can be silent where a real phone isn't.
    fn let_it_ring(&self) {
        // After its very first start, Android is silent until somebody has gone through its setup. This one may have
        // none, so this does the same to the status bar, and that's what Android waits for.
        for is_on in ["true", "false"] {
            self.shell(["cmd", "statusbar", "disable-for-setup", is_on]);
        }
        // Newer versions become silent if there are many notifications in a short time, and each run has many.
        self.shell(["settings put system notification_cooldown_enabled 0"]);
    }

    /// Android doesn't let each notification ring, but it writes down what it has done.
    fn wait_for_sound(&self, talk: &Talk) {
        let alerts = "logcat -b events -d -v raw notification_alert:I '*:S'";
        let start = Instant::now();
        loop {
            let alerts = self.shell([alerts]);
            // Each line has the key of the notification, and whether it has vibrated and made a sound.
            let mut its = alerts.lines().filter(|line| line.contains(&talk.session));
            if its.any(|line| line.contains(",1,1,")) {
                return;
            }
            assert!(start.elapsed() < PATIENCE, "it's silent: {alerts}");
            sleep(Duration::from_millis(300));
        }
    }

    /// The user does something else, and Android needs the memory.
    fn end_app(&self) {
        self.shell(["input", "keyevent", "KEYCODE_HOME"]);
        // Android only does this to apps that nobody looks at.
        let start = Instant::now();
        while !self.shell(["pidof", APP]).trim().is_empty() {
            assert!(start.elapsed() < PATIENCE, "the app doesn't end");
            sleep(Duration::from_millis(500));
            self.shell(["am", "kill", APP]);
        }
    }

    fn nodes(&self) -> Vec<Node> {
        nodes_in(&self.adb(SCREEN))
    }

    /// What the phone knows about it, for whoever wants to find out why a tour has failed.
    fn report(&self) -> String {
        let screen = self.ask(SCREEN).map(|screen| {
            let words = nodes_in(&screen).into_iter().map(|node| node.text);
            let words: Vec<_> = words.collect();
            // Without any words, it says why there are none.
            match words.is_empty() {
                true => screen,
                false => format!("{words:?}"),
            }
        });
        let last = |answer: Result<String, String>, count: usize, is_it: &dyn Fn(&str) -> bool| {
            answer.map(|answer| {
                let lines: Vec<_> = answer.lines().filter(|line| is_it(line)).collect();
                lines[lines.len().saturating_sub(count)..].join("\n")
            })
        };
        let log = self.ask(["shell", "logcat", "-d", "-v", "time", "phone:V", "*:S"]);
        let log = last(log, 100, &|_| true);
        // When the app was started and ended, what Android has opened, and which notification somebody has
        // tapped on.
        let kinds = [
            "am_proc_start",
            "am_proc_died",
            "am_kill",
            "am_crash",
            "am_anr",
            "notification_clicked",
            "create_activity",
            "new_intent",
        ];
        let events = self.ask(["shell", "logcat", "-b", "events", "-d", "-v", "time"]);
        let events = last(events, 30, &|line| {
            line.contains(APP) && kinds.iter().any(|kind| line.contains(kind))
        });
        let [screen, log, events] = [screen, log, events].map(|it| it.unwrap_or_else(|it| it));
        format!(
            "----- on the screen: {screen}\n----- the end of the app's log -----\n{log}\n\
             ----- what has happened to the app -----\n{events}"
        )
    }

    fn until<T>(&self, what: &str, look: impl Fn(&[Node]) -> Option<T>) -> T {
        note(format!("waits for {what}"));
        let start = Instant::now();
        loop {
            let nodes = self.nodes();
            if let Some((message, button)) = too_slow(&nodes) {
                note(&*message.text);
                self.tap_at(button.middle);
            } else if let Some(found) = look(&nodes) {
                return found;
            }
            let texts: Vec<_> = nodes.iter().map(|node| &node.text).collect();
            assert!(
                start.elapsed() < PATIENCE,
                "waited too long for {what}. There's only {texts:#?}"
            );
            sleep(Duration::from_millis(200));
        }
    }

    /// Something that says exactly this, or else something that has it in it.
    fn find(&self, words: &str) -> Node {
        self.until(words, |nodes| {
            let exact = nodes.iter().find(|node| node.text == words);
            let part = || nodes.iter().find(|node| node.text.contains(words));
            exact.or_else(part).cloned()
        })
    }

    fn tap(&self, words: &str) {
        self.tap_at(self.find(words).middle);
    }

    /// The buttons of a question only count after somebody has had the time to read it.
    fn tap_when_it_counts(&self, words: &str) {
        self.until("a button that counts", |nodes| {
            let mut nodes = nodes.iter();
            nodes
                .find(|node| node.text.starts_with(words) && node.is_enabled)
                .map(drop)
        });
        self.tap(words);
    }

    fn tap_at(&self, (x, y): (i32, i32)) {
        self.shell(["input", "tap", &x.to_string(), &y.to_string()]);
    }

    /// Opens the panel with the notifications and taps on this one. On a slow machine, the panel moves
    /// for a while, and the notifications in it, too.
    fn tap_notice(&self, words: &str) {
        self.shell(["cmd", "statusbar", "expand-notifications"]);
        let start = Instant::now();
        let mut middle = self.find(words).middle;
        loop {
            sleep(Duration::from_secs(1));
            let now = self.find(words).middle;
            if now == middle {
                break;
            }
            assert!(start.elapsed() < PATIENCE, "{words} doesn't stand still");
            middle = now;
        }
        self.tap_at(middle);
    }

    /// Only for text without anything that a shell would understand.
    fn write(&self, text: &str) {
        // The keyboard may still be on its way.
        sleep(Duration::from_secs(1));
        self.shell(["input", "text", &text.replace(' ', "%s")]);
    }

    /// Pairs it like somebody who reads the code from the computer's screen. `hears` is what they
    /// choose for the time when the app is closed.
    async fn pair(&self, there: &Follower, line: &Line, hears: &str) {
        let params = StartPairing {
            channel: DEVICES.into(),
            rights: Rights::Full,
        };
        let code: PairingCode = there.client.request(PAIR, params).await.unwrap();
        self.tap("Pair with a computer");
        self.tap("Address");
        self.write(&at_the_emulator(&line.address));
        self.tap("Code");
        self.write(&code.code.to_lowercase());
        self.tap("Pair");
        self.tap("Hear when an agent needs you");
        self.tap(hears);
        self.tap("Done");
        self.find("Find a session");
    }
}

/// A phone that lies on a table for a while. Android cuts off most apps then.
struct Asleep<'a>(&'a Phone);

impl<'a> Asleep<'a> {
    fn new(phone: &'a Phone) -> Self {
        let asleep = Self(phone);
        // Only Android may sleep. If Linux does it as well, nobody hears `adb` any more. The emulator takes this
        // lock when it starts, but now and then it isn't there.
        let lock = "'echo emulator_wake_lock > /sys/power/wake_lock; cat /sys/power/wake_lock'";
        let locks = phone.shell(["su", "0", "sh", "-c", lock, "2>&1"]);
        assert!(locks.contains("emulator_wake_lock"), "{locks}");
        phone.shell(["dumpsys", "battery", "unplug"]);
        phone.shell(["input", "keyevent", "KEYCODE_SLEEP"]);
        // Some emulators don't do this by themselves.
        phone.shell(["dumpsys", "deviceidle", "enable", "all"]);
        phone.shell(["dumpsys", "deviceidle", "force-idle"]);
        let state = phone.shell(["dumpsys", "deviceidle", "get", "deep"]);
        assert_eq!(state.trim(), "IDLE");
        asleep
    }
}

impl Drop for Asleep<'_> {
    fn drop(&mut self) {
        self.0.tidy_up(&[
            &["dumpsys", "deviceidle", "unforce"],
            &["dumpsys", "battery", "reset"],
            &["input", "keyevent", "KEYCODE_WAKEUP"],
            &["wm", "dismiss-keyguard"],
        ]);
    }
}

/// The home screen doesn't react, like on a slow phone. Until it's there, Android doesn't say that nobody sees the app
/// any more. At the end, there's a new one, like after an update.
struct SlowHome<'a> {
    phone: &'a Phone,
    package: String,
}

impl<'a> SlowHome<'a> {
    const WHICH: &'static str = "-a android.intent.action.MAIN -c android.intent.category.HOME";

    fn new(phone: &'a Phone) -> Self {
        let which = ["cmd", "package", "resolve-activity", "--brief", Self::WHICH];
        let found = phone.shell(which);
        let activity = found.lines().last().unwrap_or_default();
        let (package, _) = activity.split_once('/').expect("a home screen");
        let process = phone.shell(["pidof", package]);
        phone.shell(["su", "0", "kill", "-STOP", process.trim()]);
        let package = package.to_owned();
        Self { phone, package }
    }
}

impl Drop for SlowHome<'_> {
    fn drop(&mut self) {
        self.phone.tidy_up(&[
            &["am", "force-stop", &self.package],
            &["am", "start", Self::WHICH],
        ]);
    }
}

/// If a tour fails, this says where it was, and what the phone knows about it.
impl Drop for Phone {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!("----- the tour -----\n{}{}", steps(), self.report());
        }
    }
}

/// The networks of a phone. They're all there again when this is gone.
struct Networks<'a>(&'a Phone);

impl Networks<'_> {
    fn turn(&self, name: &str, is_on: bool) {
        let state = if is_on { "enable" } else { "disable" };
        self.0.shell(["svc", name, state]);
    }

    /// Android can take its time until a network works, and the app can do nothing about that.
    fn wait(&self) {
        let start = Instant::now();
        let ping = ["ping", "-c", "1", "-W", "1", COMPUTER];
        while !self.0.shell(ping).contains(" 0% packet loss") {
            assert!(start.elapsed() < 3 * PATIENCE, "the phone gets no network");
            sleep(Duration::from_millis(300));
        }
    }
}

impl Drop for Networks<'_> {
    fn drop(&mut self) {
        self.0
            .tidy_up(&[&["svc", "wifi", "enable"], &["svc", "data", "enable"]]);
    }
}

/// Reads the texts of an app's notifications from what `dumpsys notification` says about all.
fn texts_of(all: &str, app: &str) -> Vec<String> {
    let head = format!(": pkg={app} ");
    let records = all.split("NotificationRecord(").skip(1);
    let records =
        records.filter(|record| record.lines().next().unwrap_or_default().contains(&head));
    let texts = records.filter_map(|record| {
        let start = "android.text=String (";
        let line = record
            .lines()
            .map(str::trim)
            .find(|it| it.starts_with(start))?;
        Some(line[start.len()..].strip_suffix(')')?.to_owned())
    });
    texts.collect()
}

fn at_the_emulator(address: &Address) -> String {
    format!("{COMPUTER}:{}", address.port)
}

/// Asks for everything on the screen.
const SCREEN: [&str; 4] = ["exec-out", "uiautomator", "dump", "/dev/tty"];

/// What the answer to [`SCREEN`] has in it.
fn nodes_in(screen: &str) -> Vec<Node> {
    screen.split("<node ").skip(1).filter_map(read).collect()
}

/// On a busy computer, something of Android's own can be too slow. The message about that covers everything until
/// somebody taps on "Wait", even if it works again by then. This returns both. If it's our app that doesn't respond,
/// the message has to stay, because then the tour has found something.
fn too_slow(nodes: &[Node]) -> Option<(&Node, &Node)> {
    let is_message = |node: &&Node| {
        node.text.ends_with(" isn't responding") && !node.text.starts_with("Sepulkit")
    };
    let message = nodes.iter().find(is_message)?;
    Some((message, nodes.iter().find(|node| node.text == "Wait")?))
}

/// Reads one node from the XML of `uiautomator`. `None` if it has no words.
fn read(node: &str) -> Option<Node> {
    let value = |name: &str| {
        let start = node.find(&format!(" {name}=\""))? + name.len() + 3;
        let text = &node[start..];
        Some(&text[..text.find('"')?])
    };
    let text = [value("text")?, value("content-desc")?];
    let text = text.into_iter().find(|text| !text.is_empty())?;
    let numbers = value("bounds")?.split(['[', ']', ',']);
    let numbers: Vec<i32> = numbers.filter_map(|number| number.parse().ok()).collect();
    let &[left, top, right, bottom] = &numbers[..] else {
        return None;
    };
    let text = [("&#10;", "\n"), ("&quot;", "\""), ("&apos;", "'")]
        .into_iter()
        .chain([("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")])
        .fold(text.to_owned(), |text, (from, to)| text.replace(from, to));
    Some(Node {
        text,
        middle: ((left + right) / 2, (top + bottom) / 2),
        is_enabled: value("enabled") == Some("true"),
    })
}

async fn server() -> (Rig, Line, Follower) {
    let (server, line) = pair::server().await;
    server.start_host();
    let there = server.client().await;
    (server, line, there)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_pairs_and_answers_and_asks() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    let write = call(
        "write",
        json!({ "path": "a.txt", "content": "from the phone" }),
    );
    let text = prompt("Write it down", &[write, say("It's done.")]);
    there.prompt(&talk, "first", &text).await.unwrap();
    there.question(&talk).await;

    let phone = Phone::with_new_app(&limit);
    phone.pair(&there, &line, "Not at all").await;
    phone.find("Needs you");
    phone.tap("Write it down");
    phone.tap_when_it_counts("Allow on");
    phone.find("It's done.");
    let written = std::fs::read_to_string(server.project().join("a.txt"));
    assert_eq!(written.unwrap(), "from the phone");

    // By now, they're tired of saying yes. The second call doesn't ask any more.
    there.prompt(&talk, "second", &risky("b")).await.unwrap();
    phone.tap_when_it_counts("Allow all in this session");
    phone.find("b is done.");
    phone.tap("Allow all");
    phone.tap("Ask me again");
    phone.until("that it asks again", |nodes| {
        let is_over = |node: &Node| node.text != "Allow all";
        nodes.iter().all(is_over).then_some(())
    });
    let write = call("write", json!({ "path": "c.txt", "content": "x" }));
    let text = prompt("Write once more", &[write, say("Then I won't.")]);
    there.prompt(&talk, "third", &text).await.unwrap();
    phone.tap_when_it_counts("Deny");
    phone.find("Then I won't.");

    phone.tap("What should it do?");
    phone.write("Thanks a lot");
    phone.tap("Send");
    let turns = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 4).then(|| turns[3].message.text.clone())
    });
    assert_eq!(turns.await, "Thanks a lot");
}

/// The user starts a session, trusts its folder, and puts the phone away until the agent is done.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_starts_a_session() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let known = there.new_session(&server).await;
    there.ask(&known, &prompt("Known", &[say("Hi.")])).await;
    let phone = Phone::with_new_app(&limit);
    phone.allow_everything();
    phone.pair(&there, &line, "At once").await;
    phone.tap("Settings");
    // The screen is still there for the second one, and there's nothing behind the list.
    let (x, y) = phone.find("Back").middle;
    phone.shell([format!("input tap {x} {y}; input tap {x} {y}").as_str()]);
    phone.tap("New session");
    let project = server.project();
    phone.tap(&project.file_name().unwrap().to_string_lossy());
    phone.tap("Trust this folder");
    phone.tap("What should it do?");
    phone.write("Say hello");
    phone.tap("Send");
    phone.find("Deterministic echo: Say hello");
    let all = there.list().await;
    let new = all.iter().find(|it| it.resource != known.session);
    let talk = Talk::named(new.unwrap().resource.rsplit('/').next().unwrap());
    there.open(&talk, None).await;
    assert_eq!(there.extra(&talk).trusted, Some(true));

    phone.shell(["input", "keyevent", "KEYCODE_HOME"]);
    // On a slow phone, the conversation is still there for a moment, and then they'd have seen the answer.
    sleep(Duration::from_secs(8));
    there.ask(&talk, &prompt("Go on", &[say("One.")])).await;
    phone.wait_for_notice("One.");
    phone.shell(["cmd", "statusbar", "expand-notifications"]);
    phone.tap("One.");
    phone.find("What should it do?");
    phone.find("One.");
    // The conversation has to stay open, whatever was on the screen before.
    sleep(Duration::from_secs(2));
    there.ask(&talk, &prompt("Go on", &[say("Two.")])).await;
    phone.find("Two.");
}

/// Somebody writes in the underground, and then looks at something else.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn nothing_gets_lost_if_android_ends_the_app() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    let phone = Phone::with_new_app(&limit);
    phone.pair(&there, &line, "Not at all").await;
    phone.tap("Hello");
    phone.find("Hi.");

    line.set(Weather::Gone);
    line.forget();
    phone.tap("What should it do?");
    phone.write("Sent from below");
    phone.tap("Send");
    phone.find("Waits for the connection");
    phone.find(" isn't there. This is from ");
    phone.tap("What should it do?");
    phone.write("Half a thou");
    phone.end_app();
    phone.start();
    // It comes back to where it was.
    phone.find("Half a thou");
    phone.find("Sent from below");
    phone.find(" isn't there.");
    phone.tap("Back");
    phone.find("A prompt waits for the connection");
    phone.tap("Hello");

    line.set(Weather::Fine);
    let sent = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 2).then(|| turns[1].message.text.clone())
    });
    assert_eq!(sent.await, "Sent from below");
    phone.find("Half a thou");
    assert_eq!(server.requests().len(), 2, "nothing was sent twice");
}

/// Somebody remembers a word, but not the conversation that it was in, and that has gone on for a while since then.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_finds_what_was_said() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, "Oysters").await;
    there.ask(&talk, "Where is the pearl?").await;
    // The phone only gets the last ones of these at first.
    for number in 0..30 {
        there.ask(&talk, &format!("Go on with {number}")).await;
    }
    let phone = Phone::with_new_app(&limit);
    phone.pair(&there, &line, "Not at all").await;
    phone.tap("Find a session");
    phone.write("pearl");
    phone.find("In your prompts");
    phone.tap("Where is the pearl?");
    phone.find("What should it do?");
    phone.find("Deterministic echo: Where is the pearl?");

    // The next one is only two taps away.
    phone.tap("Back");
    phone.find("In your prompts");
    phone.tap("Clear");
    phone.until("the usual list", |nodes| {
        let is_over = |node: &Node| node.text != "In your prompts";
        nodes.iter().all(is_over).then_some(())
    });
    // They were at that place the last time, so the app comes back to it.
    phone.tap("Oysters");
    phone.tap("To the end");
    phone.find("Deterministic echo: Go on with 29");
}

/// Wi-Fi at home, mobile data outside, nothing at all in a lift, then mobile data and Wi-Fi again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_goes_out_and_comes_back() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    let phone = Phone::with_new_app(&limit);
    phone.pair(&there, &line, "Not at all").await;
    phone.tap("Hello");
    phone.find("Hi.");

    let networks = Networks(&phone);
    networks.turn("wifi", false);
    there.ask(&talk, &prompt("Go on", &[say("Outside.")])).await;
    phone.find("Outside.");

    networks.turn("data", false);
    phone.tap("What should it do?");
    phone.write("From a lift");
    phone.tap("Send");
    phone.find("Waits for the connection");
    phone.find(" isn't there. This is from ");
    networks.turn("data", true);
    networks.wait();
    let sent = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 3).then(|| turns[2].message.text.clone())
    });
    assert_eq!(sent.await, "From a lift");
    phone.until("the end of the warning", |nodes| {
        let is_over = |node: &Node| !node.text.contains(" isn't there");
        nodes.iter().all(is_over).then_some(())
    });

    // On some emulators, it takes minutes until this one works. The app doesn't have to wait for it.
    networks.turn("wifi", true);
    there.ask(&talk, &prompt("Go on", &[say("At home.")])).await;
    phone.find("At home.");
}

/// An extension has a panel, and somebody uses it with their fingers.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_uses_a_panel() {
    let limit = Limit::new();
    let (_server, line, there, _) = server_with_kit().await;
    let phone = Phone::with_new_app(&limit);
    phone.pair(&there, &line, "Not at all").await;
    phone.tap("Make a kit");
    phone.find("It's live.");
    phone.tap("Extensions");
    phone.tap("Greet somebody");
    phone.tap("/kit.greet");
    phone.write("Ada");
    phone.tap("Send");
    phone.find("Hello, Ada!");
    phone.tap("Extensions");
    phone.tap("Kit");
    phone.find("Last: nothing.");
    phone.tap("Tap");
    phone.find("Last: a tap.");
    phone.tap("Clear");
    phone.find("The extension kit asks");
    phone.tap("Yes, do it");
    phone.find("Last: nothing at all.");
    phone.tap("Size: small");
    phone.tap("large");
    phone.find("Size: large");

    phone.tap("Name");
    phone.write("ADA");
    phone.find("ada");
    phone.tap("Note");
    phone.write("milk");
    phone.shell(["input", "keyevent", "KEYCODE_ENTER"]);
    phone.find("Last: milk.");
    phone.shell(["input", "keyevent", "KEYCODE_BACK"]);

    // The cell in the middle of the lower row.
    let (x, y) = phone.find("Field").middle;
    let (x, y) = (x.to_string(), (y + 40).to_string());
    phone.shell(["input", "tap", &x, &y]);
    phone.find("Last: a tap on 1/1.");
    phone.shell(["input", "swipe", &x, &y, &x, &y, "1000"]);
    phone.find("Last: 1/1 was held.");
    phone.tap("Show the keyboard");
    phone.write("7");
    phone.find("Last: 7 at 1/1.");
    phone.shell(["input", "keyevent", "KEYCODE_BACK"]);

    // From the hundredth on, its rows only come when somebody gets there.
    let number = phone.until("the next rows", |nodes| {
        let numbers = nodes
            .iter()
            .filter_map(|node| node.text.strip_prefix("Item "));
        let number = numbers.filter_map(|it| it.parse::<u32>().ok()).max();
        let number = number.filter(|number| *number > 120);
        if number.is_none() {
            phone.shell(["input", "swipe", "500", "1600", "500", "300", "80"]);
        }
        number.map(|number| number - 2)
    });
    phone.tap(&format!("Item {number}"));
    phone.tap("Back");
    phone.tap("Extensions");
    phone.tap("Kit");
    phone.find(&format!("Last: item {number}."));
}

/// The phone is in a pocket, and an agent needs somebody. Nothing that usually happens to a phone
/// there may keep it from ringing.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn a_phone_in_a_pocket_rings() {
    let limit = Limit::new();
    let (server, line, mut there) = server().await;
    let phone = Phone::with_new_app(&limit);
    phone.allow_everything();
    phone.let_it_ring();
    phone.pair(&there, &line, "At once").await;
    // The first question comes while the app is still on the screen, but nobody looks at it any more.
    let home = SlowHome::new(&phone);
    phone.shell(["input", "keyevent", "KEYCODE_HOME"]);
    let first = ask(&mut there, &server, "first").await;
    phone.wait_for_questions(&["first"]);

    let asleep = Asleep::new(&phone);
    let second = ask(&mut there, &server, "second").await;
    phone.wait_for_questions(&["first", "second"]);
    // If the app left it to Android to make a bundle of them, only the first one would ring on Android 16.
    phone.wait_for_sound(&second);
    // If what was on top of the app ends, Android 10 starts the app for a moment, although the screen is off.
    drop(home);
    // The network has forgotten the connection, and nobody has told the phone. If Android changes to another
    // network at that moment, the app finds out by itself, and then this has to happen once more.
    let mut tries = 0;
    let third = loop {
        line.forget();
        let third = ask(&mut there, &server, "third").await;
        sleep(Duration::from_secs(5));
        if !phone.notices().contains(&question("third")) {
            break third;
        }
        tries += 1;
        assert!(tries < 3, "nobody forgets the connection");
        there.stop(&third, "third").await.unwrap();
        phone.wait_for_questions(&["first", "second"]);
    };
    phone.wake_app();
    phone.wait_for_questions(&["first", "second", "third"]);
    drop(asleep);

    // Whoever is at the computer stops the first one.
    there.stop(&first, "first").await.unwrap();
    phone.wait_for_questions(&["second", "third"]);
    phone.kill_app();
    let fourth = ask(&mut there, &server, "fourth").await;
    phone.wait_for_questions(&["second", "third", "fourth"]);
    there.stop(&second, "second").await.unwrap();
    there.stop(&third, "third").await.unwrap();
    phone.wait_for_questions(&["fourth"]);

    phone.tap_notice("Write fourth");
    phone.find("Allow on");
    // They're looking at it.
    phone.wait_for_questions(&[]);
    let question = there.question(&fourth).await;
    there.answer(&fourth, &question, true, None).await.unwrap();
    phone.find("It's done.");

    // Two of them make a bundle. Whether it's open is up to Android, so this is only what a tap on it does: it leads
    // to the list, also if the app was somewhere else. In the settings, nothing says that an agent needs them.
    phone.shell(["input", "keyevent", "KEYCODE_HOME"]);
    ask(&mut there, &server, "fifth").await;
    ask(&mut there, &server, "sixth").await;
    phone.wait_for_questions(&["fifth", "sixth"]);
    let activity = format!("{APP}/.MainActivity");
    phone.shell(["am", "start", "-a", "all", "-n", &activity]);
    phone.wait_for_questions(&[]);
    // For a moment, the banner of a notification still covers the top of the screen, and gets the tap.
    phone.until("the settings", |nodes| {
        let find = |words: &str| nodes.iter().find(|node| node.text == words);
        let is_there = find("Hear from your agents when this app is closed").is_some();
        let button = find("Settings").filter(|_| !is_there);
        button.inspect(|button| phone.tap_at(button.middle));
        is_there.then_some(())
    });
    ask(&mut there, &server, "seventh").await;
    phone.wait_for_questions(&["seventh"]);
    phone.shell(["input", "keyevent", "KEYCODE_BACK"]);
    phone.wait_for_questions(&[]);

    // They lock the phone with the list in front of them, and Android ends the app. If another one is updated after
    // that, Android 16 starts this one for a moment, and nobody sees it.
    let _asleep = Asleep::new(&phone);
    sleep(Duration::from_secs(3));
    phone.kill_app();
    ask(&mut there, &server, "eighth").await;
    phone.wait_for_questions(&["eighth"]);
    phone.shell(["am", "force-stop", "com.android.settings"]);
    ask(&mut there, &server, "ninth").await;
    phone.wait_for_questions(&["eighth", "ninth"]);
}

/// An agent wants to write a file, and somebody has to say whether it may.
async fn ask(there: &mut Follower, server: &Rig, name: &str) -> Talk {
    let write = call(
        "write",
        json!({ "path": format!("{name}.txt"), "content": "x" }),
    );
    let talk = there.new_session(server).await;
    let text = prompt(&format!("Write {name}"), &[write, say("It's done.")]);
    there.prompt(&talk, name, &text).await.unwrap();
    talk
}

/// What a notification says about it.
fn question(name: &str) -> String {
    format!("Needs your answer: Write {name}.txt")
}

/// An automation needs somebody at night. Whoever allows everything then isn't asked by the next run either,
/// and has to know that. The way back is for all of them, too. In the morning, the runs that were done share
/// a row in the list.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_allows_everything_in_all_runs() {
    let limit = Limit::new();
    let (server, line, there) = server().await;
    let automation = |arguments: &[&str]| {
        let done = sepulkit(&server, &[&["automation"], arguments].concat());
        println!("{arguments:?}: {done:?}");
        done.code
    };
    let (is_done, asks) = (0, 3);
    let when = "every day at 9:00";
    let added = automation(&["add", "Build", "--when", when, &risky("build")]);
    assert_eq!(added, is_done);
    let phone = Phone::with_new_app(&limit);
    phone.allow_everything();
    phone.pair(&there, &line, "At once").await;
    phone.shell(["input", "keyevent", "KEYCODE_HOME"]);
    assert_eq!(automation(&["run", "Build"]), asks);

    phone.tap_notice("Build");
    phone.tap_when_it_counts("Allow all in all runs of this automation");
    phone.find("build is done.");
    for _ in 0..2 {
        assert_eq!(automation(&["run", "Build"]), is_done);
    }
    phone.tap("Allow all, in all runs");
    phone.tap("Ask me again in all runs");
    phone.until("that they ask again", |nodes| {
        let is_over = |node: &Node| node.text != "Allow all, in all runs";
        nodes.iter().all(is_over).then_some(())
    });
    assert_eq!(automation(&["run", "Build"]), asks);

    phone.shell(["input", "keyevent", "KEYCODE_BACK"]);
    phone.tap("Show all");
    let last = phone.until("each run", |nodes| {
        let results = nodes.iter().filter(|node| node.text == "build is done.");
        let results: Vec<_> = results.map(|node| node.middle).collect();
        // The row that they share says it, too.
        (results.len() > 2).then(|| results[results.len() - 1])
    });
    phone.tap_at(last);
    phone.find("What should it do?");
}

/// Not everybody allows the app to use the battery as it likes. Android has to let it listen again
/// after an update anyway, and it only does that at the right moment.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn a_phone_listens_again_after_an_update() {
    let limit = Limit::new();
    let (_server, line, there) = server().await;
    let phone = Phone::with_new_app(&limit);
    phone.allow_everything();
    phone.pair(&there, &line, "At once").await;
    phone.save_battery();
    phone.shell(["input", "keyevent", "KEYCODE_HOME"]);
    let is_listening = |notices: &[String]| notices.iter().any(|it| it.starts_with("Connected to"));
    phone.wait_for_notices(is_listening);
    // From now on, Android takes it for an app that nobody looks at.
    sleep(Duration::from_secs(10));
    phone.update_app();
    phone.wait_for_notices(|notices| !is_listening(notices));
    phone.wait_for_notices(is_listening);
}

#[test]
fn a_notification_can_be_read() {
    let all = "  NotificationRecord(0x06: pkg=other.app user=UserHandle{0} id=1 tag=null
        extras={
            android.text=String (Not this one)
        }
      NotificationRecord(0x07: pkg=our.app user=UserHandle{0} id=2 tag=a
        extras={
            android.title=String (Title)
            android.text=String (Needs you (now))
            android.bigText=String (Needs you (now) and more)
        }";
    assert_eq!(texts_of(all, "our.app"), ["Needs you (now)"]);
}

#[test]
fn only_android_itself_may_be_too_slow() {
    let message = |name: &str| {
        let texts = [&format!("{name} isn't responding"), "Close app", "Wait"];
        texts.map(|text| Node {
            text: text.to_owned(),
            middle: (text.len() as i32, 0),
            is_enabled: true,
        })
    };
    let nodes = message("System UI");
    let (_, button) = too_slow(&nodes).unwrap();
    assert_eq!(button.middle, (4, 0));
    assert!(too_slow(&message("Sepulkit")).is_none());
}

#[test]
fn a_screen_can_be_read() {
    let node = r#"index="0" text="It&apos;s &lt;b&gt;" resource-id="" class="a" content-desc="" enabled="false" bounds="[10,20][30,60]" />"#;
    let read = read(&format!(" {node}")).unwrap();
    assert_eq!((&*read.text, read.middle), ("It's <b>", (20, 40)));
    assert!(!read.is_enabled);
    assert_eq!(
        at_the_emulator(&Address::new("127.0.0.1", 4750)),
        "10.0.2.2:4750"
    );
}
