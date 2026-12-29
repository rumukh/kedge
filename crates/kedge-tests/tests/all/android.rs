//! The app for Android as people install it, on an emulator. The tests use it like somebody with a
//! finger: they look for words on the screen and tap on them.
//!
//! They need an emulator where the app is installed, so they only run if somebody wants it, see
//! `docs/android.md`.

use std::{
    ffi::OsStr,
    path::PathBuf,
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

use kedge_link::{
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    remote::address::Address,
};
use kedge_tests::script::{call, prompt, say};
use serde_json::json;

use crate::{
    pair::{self, Line, Weather},
    rig::{Follower, Rig, hide_window},
};

/// What Android calls the app, unless `KEDGE_PHONE_APP` says something else, and where its code is.
const APP: &str = "placeholder.phone";
const ACTIVITY: &str = "placeholder.phone.MainActivity";

/// An emulator in CI can take its time.
const PATIENCE: Duration = Duration::from_secs(90);

struct Phone {
    name: String,
    app: String,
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
    /// With an app that nobody has used yet.
    fn with_new_app() -> Self {
        let name = std::env::var("KEDGE_PHONE").expect("KEDGE_PHONE says which emulator");
        // Somebody's own phone may be connected to this computer, too.
        assert!(name.starts_with("emulator-"), "{name} isn't an emulator");
        let app = std::env::var("KEDGE_PHONE_APP").unwrap_or_else(|_| APP.into());
        let phone = Self { name, app };
        phone.shell(["pm", "clear", &phone.app]);
        phone.start();
        phone
    }

    fn adb<S: AsRef<OsStr>>(&self, arguments: impl IntoIterator<Item = S>) -> String {
        let folder = std::env::var_os("ANDROID_HOME").map(PathBuf::from);
        let program = folder.map(|folder| folder.join("platform-tools").join("adb"));
        let mut command = Command::new(program.unwrap_or_else(|| "adb".into()));
        command.args(["-s", &self.name]).args(arguments);
        hide_window(&mut command);
        let output = command
            .output()
            .expect("adb, which is a part of Android's SDK");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn shell<const N: usize>(&self, arguments: [&str; N]) -> String {
        self.adb(["shell"].into_iter().chain(arguments))
    }

    fn start(&self) {
        let activity = format!("{}/{ACTIVITY}", self.app);
        self.shell(["am", "start", "-W", "-n", &activity]);
    }

    /// The user does something else, and Android needs the memory.
    fn end_app(&self) {
        self.shell(["input", "keyevent", "KEYCODE_HOME"]);
        // Android only does this to apps that nobody looks at.
        let start = Instant::now();
        while !self.shell(["pidof", &self.app]).trim().is_empty() {
            assert!(start.elapsed() < PATIENCE, "the app doesn't end");
            sleep(Duration::from_millis(500));
            self.shell(["am", "kill", &self.app]);
        }
    }

    fn nodes(&self) -> Vec<Node> {
        let screen = self.adb(["exec-out", "uiautomator", "dump", "/dev/tty"]);
        screen.split("<node ").skip(1).filter_map(read).collect()
    }

    fn until<T>(&self, what: &str, look: impl Fn(&[Node]) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            let nodes = self.nodes();
            if let Some(found) = look(&nodes) {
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
        let (x, y) = self.find(words).middle;
        self.shell(["input", "tap", &x.to_string(), &y.to_string()]);
    }

    /// Only for text without anything that a shell would understand.
    fn write(&self, text: &str) {
        // The keyboard may still be on its way.
        sleep(Duration::from_secs(1));
        self.shell(["input", "text", &text.replace(' ', "%s")]);
    }

    /// Pairs it like somebody who reads the code from the computer's screen.
    async fn pair(&self, there: &Follower, line: &Line) {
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
        self.find("Find a session");
    }
}

/// The networks of a phone. They're all there again when this is gone.
struct Networks<'a>(&'a Phone);

impl Networks<'_> {
    fn turn(&self, name: &str, is_on: bool) {
        let state = if is_on { "enable" } else { "disable" };
        self.0.shell(["svc", name, state]);
    }
}

impl Drop for Networks<'_> {
    fn drop(&mut self) {
        self.turn("wifi", true);
        self.turn("data", true);
    }
}

/// An emulator reaches the computer that it runs on in its own way.
fn at_the_emulator(address: &Address) -> String {
    format!("10.0.2.2:{}", address.port)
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
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    let write = call(
        "write",
        json!({ "path": "a.txt", "content": "from the phone" }),
    );
    let text = prompt("Write it down", &[write, say("It's done.")]);
    there.prompt(&talk, "first", &text).await.unwrap();
    there.question(&talk).await;

    let phone = Phone::with_new_app();
    phone.pair(&there, &line).await;
    phone.find("Needs you");
    phone.tap("Write it down");
    phone.until("a button that counts", |nodes| {
        let mut nodes = nodes.iter();
        nodes
            .find(|node| node.text.starts_with("Allow on") && node.is_enabled)
            .map(drop)
    });
    phone.tap("Allow on");
    phone.find("It's done.");
    let written = std::fs::read_to_string(server.project().join("a.txt"));
    assert_eq!(written.unwrap(), "from the phone");

    phone.tap("What should it do?");
    phone.write("Thanks a lot");
    phone.tap("Send");
    let turns = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 2).then(|| turns[1].message.text.clone())
    });
    assert_eq!(turns.await, "Thanks a lot");
}

/// Somebody writes in the underground, and then looks at something else.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn nothing_gets_lost_if_android_ends_the_app() {
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    let phone = Phone::with_new_app();
    phone.pair(&there, &line).await;
    phone.tap("Hello");
    phone.find("Hi.");

    line.set(Weather::Gone);
    line.forget();
    phone.tap("What should it do?");
    phone.write("Sent from below");
    phone.tap("Send");
    phone.find("Waits for the connection");
    phone.tap("What should it do?");
    phone.write("Half a thou");
    phone.end_app();
    phone.start();
    // It comes back to where it was.
    phone.find("Half a thou");
    phone.find("Sent from below");

    line.set(Weather::Fine);
    let sent = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 2).then(|| turns[1].message.text.clone())
    });
    assert_eq!(sent.await, "Sent from below");
    phone.find("Half a thou");
    assert_eq!(server.requests().len(), 2, "nothing was sent twice");
}

/// Wi-Fi at home, mobile data outside, nothing at all in a lift, and Wi-Fi again.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs an emulator with the app"]
async fn somebody_goes_out_and_comes_back() {
    let (server, line, mut there) = server().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    let phone = Phone::with_new_app();
    phone.pair(&there, &line).await;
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
    networks.turn("wifi", true);
    let sent = there.until("the prompt", |it| {
        let turns = &it.chat(&talk).turns;
        (turns.len() == 3).then(|| turns[2].message.text.clone())
    });
    assert_eq!(sent.await, "From a lift");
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
