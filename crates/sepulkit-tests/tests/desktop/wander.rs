//! Somebody who does anything in any order, while hosts and the network come and go.
//!
//! A click may be meant to open a link or a folder in another program. In tests, the app does nothing
//! then, and Windows doesn't let it touch the clipboard. So nothing gets from here to a person.
//!
//! `SEPULKIT_WANDER` is how many seconds it takes, and `SEPULKIT_WALK` how many at most until the app is
//! started again. It prints its seed, and with `SEPULKIT_SEED`, the same person comes again. But it's
//! never quite the same, because the hosts take different times.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
use std::{fs::File, os::windows::fs::OpenOptionsExt as _};

use ahp_types::state::{AutomationState, ChatState};
use gpui_kit::{
    App, AppContext as _, MouseButton, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent,
    point, px, test::TestWindowExt as _,
};
use sepulkit_desktop::{
    host::Host,
    key::HostId,
    sessions::Sessions,
    view::{commands::COMMANDS, frame::Frame},
    work::When,
};
use sepulkit_link::{
    automations::AUTOMATIONS,
    devices::{CHANGE_DEVICE, ChangeDevice, DEVICES, REMOVE_DEVICE, RemoveDevice, Rights},
    extensions::{EXTENSIONS, Listed, PUBLISH_EXTENSION, PublishExtension, PublishResult},
    remote::known::Known,
};
use sepulkit_panels::PanelName;
use sepulkit_tests::{
    dice::Dice,
    script::{Failure, Step, call, prompt, say},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    devices::{in_the_background, make_session, pair_of, start_server},
    driver::{Driver, Part, SCALE, number, pictures},
    extensions,
    pair::{Pair, Weather, introduce},
    rig::{Rig, Talk, message, text},
    tests::{draft, marks, project, tell_the_rig},
};

const SEED: &str = "SEPULKIT_SEED";
const SECONDS: &str = "SEPULKIT_WANDER";
const WALK: &str = "SEPULKIT_WALK";

/// A step takes a few frames at most, or one for each letter. This leaves room for a debug build on
/// a busy computer, also if its processor draws everything, and four times as many pixels as usual.
const LONGEST_STEP: Duration = Duration::from_secs(90);
/// While agents work, the hosts may already know more than the window. But not for so long.
const LONGEST_DOUBT: Duration = Duration::from_secs(40);
/// So long, no key may go to nobody.
const LONGEST_GAP: Duration = Duration::from_secs(2);

/// How large everything can be on a screen.
const SCALES: &[&str] = &["1", "1.25", "1.5", "2"];

/// What extensions add to the window, on both devices.
const ADDED: &[(&str, &str)] = &[
    ("charts.ts", extensions::CHARTS),
    ("colours.ts", extensions::COLOURS),
    ("counter.ts", extensions::COUNTER),
    ("gallery.ts", extensions::GALLERY),
    ("kitchen.ts", extensions::KITCHEN),
];

/// The next version of one of them, which gets stuck at the first click.
const STUCK: &str = "stuck.ts";

const PANELS: &[(&str, &str)] = &[
    ("counter", "main"),
    ("kitchen", "main"),
    ("gallery", "controls"),
    ("gallery", "lists"),
    ("gallery", "drawings"),
];

/// After so many seconds at most, the hosts and the network are there again, and everything has to
/// work.
fn longest_walk() -> u64 {
    number(WALK).unwrap_or(40).max(10)
}

/// How many megabytes a process has.
#[cfg(windows)]
fn memory_of(process: u32) -> u64 {
    crate::windows::used(process).memory as u64 / (1 << 20)
}

#[cfg(unix)]
fn memory_of(process: u32) -> u64 {
    let about = fs::read_to_string(format!("/proc/{process}/status")).unwrap_or_default();
    let own = about.lines().find(|line| line.starts_with("RssAnon:"));
    let kilobytes = own.and_then(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok());
    kilobytes.unwrap_or_default() / 1_024
}

/// What happens around the person.
pub fn wander() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let seed = number(SEED).unwrap_or(now.as_secs());
    println!("{SEED}={seed}");
    in_the_background(async || {
        let mut people = Dice(seed);
        let mut dice = Dice(people.number());
        let pair = pair_of(Rig::with_extensions(), Rig::with_extensions()).await;
        for rig in [&pair.server, &pair.laptop] {
            let stuck = extensions::COUNTER.replace("void sessionState.count++", "{ for (;;); }");
            rig.file(STUCK, &stuck);
        }
        let mut walks = 0;
        let mut owner = pair.server.client().await;
        for title in ["Backups", "The old disk", "Certificates"] {
            make_session(&mut owner, &pair.server, title).await;
        }
        drop(owner);
        let mut disk = Disk {
            folder: pair.laptop.place.folder.join("desktop"),
            #[cfg(windows)]
            held: None,
        };
        let mut are_apart = false;
        let end = Instant::now() + Duration::from_secs(number(SECONDS).unwrap_or(60));
        while Instant::now() < end {
            let seed = people.number().to_string();
            println!("a walk with {SEED}={seed}");
            let folder = &pair.laptop.place.folder;
            if !pair.server.has_host() {
                start_server(&pair.server);
            }
            walks += 1;
            for rig in [&pair.server, &pair.laptop] {
                if rig.has_host() {
                    install_all(rig, walks).await;
                    automate(rig);
                }
            }
            let marks = pair.laptop.marks();
            let calm = marks.join("calm");
            for file in ["calm", SHOWN, EXPECTED, "agreed"] {
                let _ = fs::remove_file(marks.join(file));
            }
            let scale = *dice.pick(SCALES);
            let variables = [(SEED, seed.as_ref()), (SCALE, scale.as_ref())];
            let mut part = Part::start_with(&pair.laptop, "wander", &variables);
            let start = Instant::now();
            let (mut next, mut weighed) = (start, start);
            loop {
                let end = part.end();
                let is_alive = start.elapsed() < Duration::from_secs(longest_walk() + 200);
                if end == Some(false) || !is_alive {
                    keep(&pair);
                    panic!("this walk has gone wrong");
                }
                if end.is_some() {
                    break;
                }
                if weighed.elapsed() > Duration::from_secs(60) {
                    weighed = Instant::now();
                    println!("{} MB after {:.0?}", memory_of(part.id()), start.elapsed());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                let is_calm = calm.exists();
                // The user can also restart a host, and here, nobody else starts it.
                if (is_calm || dice.roll(20) == 0) && !pair.laptop.has_host() {
                    pair.laptop.start_host();
                }
                if (is_calm || dice.roll(40) == 0) && !pair.server.has_host() {
                    start_server(&pair.server);
                }
                if is_calm {
                    pair.line.set(Weather::Fine);
                    disk.allow();
                    // The user may also have forgotten the server in the window.
                    let is_known = !Known::new(folder).list().unwrap().is_empty();
                    if std::mem::take(&mut are_apart) || !is_known {
                        let address = &pair.line.address;
                        introduce(&pair.server, address, &pair.laptop, Rights::Full).await;
                    }
                    compare(&pair).await;
                    continue;
                }
                if Instant::now() < next {
                    continue;
                }
                next = Instant::now() + Duration::from_millis(dice.roll(4_000) as u64);
                match dice.roll(18) {
                    0 | 1 => pair.line.set(Weather::Gone),
                    2 => {
                        let slow = Weather::Slow(Duration::from_millis(150), 100_000);
                        pair.line.set(slow);
                    }
                    3 => pair.line.cut(),
                    4 => pair.line.forget(),
                    5 if pair.laptop.has_host() => pair.laptop.kill_host(),
                    6 if pair.server.has_host() => pair.server.kill_host(),
                    // On a long walk, that's rarer.
                    7 if dice.roll(longest_walk() as usize / 13 + 1) == 0 => {
                        println!("the app is killed");
                        part.kill();
                        break;
                    }
                    8 | 9 if pair.server.has_host() => {
                        are_apart = true;
                        come_apart(&pair, &mut dice).await;
                    }
                    10 => disk.refuse(),
                    11 | 12 => disk.allow(),
                    _ => pair.line.set(Weather::Fine),
                }
            }
            disk.allow();
        }
    });
}

/// The user adds the newest version of all extensions. The person may have removed or broken them.
async fn install_all(rig: &Rig, walk: usize) {
    let client = rig.client().await;
    for (file, source) in ADDED {
        let mut wanted = PublishExtension {
            id: Uuid::now_v7(),
            channel: EXTENSIONS.into(),
            source: format!("{source}\n// Walk {walk}\n"),
            file: Some((*file).into()),
            change: String::new(),
            replaces: None,
            approved: None,
        };
        loop {
            let result = client.client.request(PUBLISH_EXTENSION, &wanted).await;
            match result.unwrap() {
                PublishResult::Published { .. } => break,
                PublishResult::Conflict { newest, .. } => {
                    wanted.id = Uuid::now_v7();
                    wanted.replaces = Some(newest);
                }
                problem => panic!("{file}: {problem:?}"),
            }
        }
    }
}

/// Something starts by itself. If it's there already, that's fine, too.
fn automate(rig: &Rig) {
    let run = call(
        "run",
        json!({ "id": Uuid::now_v7().to_string(), "ask": true }),
    );
    let asks = prompt("May I?", &[run, say("Thanks.")]);
    let news = prompt("News", &[say("Two new issues.")]);
    let quiet = prompt("Quiet", &[say("Nothing to report.")]);
    for (name, prompt) in [("Asks", asks), ("News", news), ("Quiet", quiet)] {
        let add = ["automation", "add", name, "--when", "every minute", &prompt];
        rig.sepulkit(&add).output().unwrap();
    }
}

/// Where the app saves everything. At times, that doesn't work.
struct Disk {
    folder: PathBuf,
    /// Nobody can replace a file that's open like this.
    #[cfg(windows)]
    held: Option<File>,
}

#[cfg(windows)]
impl Disk {
    fn refuse(&mut self) {
        let file = self.folder.join("window.json");
        self.held = File::options().read(true).share_mode(0).open(file).ok();
    }

    fn allow(&mut self) {
        self.held = None;
    }
}

#[cfg(unix)]
impl Disk {
    fn refuse(&mut self) {
        self.set_mode(0o500);
    }

    fn allow(&mut self) {
        self.set_mode(0o700);
    }

    fn set_mode(&self, mode: u32) {
        for folder in [self.folder.join("drafts"), self.folder.clone()] {
            let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
            let _ = fs::set_permissions(folder, mode);
        }
    }
}

/// Somebody changes what the two devices have to do with each other.
async fn come_apart(pair: &Pair, dice: &mut Dice) {
    let known = Known::new(&pair.laptop.place.folder);
    let server = &pair.way.device;
    let owner = pair.server.client().await;
    let (channel, device) = (DEVICES.to_owned(), pair.laptop_id());
    let rights = match dice.roll(5) {
        0 => return known.forget(server).unwrap(),
        1 => {
            let name = dice.pick(&["server", "attic", "the small computer under the stairs"]);
            // It may be forgotten already.
            let _ = known.rename(server, name);
            return;
        }
        2 => {
            let params = RemoveDevice { channel, device };
            let _ = owner.client.request::<Value>(REMOVE_DEVICE, params).await;
            return;
        }
        3 => Rights::Full,
        _ => Rights::ViewOnly,
    };
    let params = ChangeDevice {
        channel,
        device,
        name: None,
        rights: Some(rights),
    };
    let _ = owner.client.request::<Value>(CHANGE_DEVICE, params).await;
}

/// What the app has saved, for whoever wants to know what has gone wrong. It's next to the pictures.
fn keep(pair: &Pair) {
    let Some(to) = pictures() else {
        return;
    };
    let from = pair.laptop.place.folder.join("desktop");
    for folder in [from.clone(), from.join("drafts")] {
        for file in fs::read_dir(folder).into_iter().flatten().flatten() {
            let _ = fs::copy(file.path(), to.join(file.file_name()));
        }
    }
    for (name, rig) in [("here", &pair.laptop), ("there", &pair.server)] {
        fs::write(to.join(format!("host-{name}.log")), rig.log()).unwrap();
    }
}

/// What the window shows at the end, and what the hosts say.
const SHOWN: &str = "shown.txt";
const EXPECTED: &str = "expected.txt";

/// The user may have forgotten the server.
const ALONE: &str = "alone";
const BOTH: &str = "both";

fn write(folder: &Path, name: &str, text: &str) {
    let new = folder.join(format!("{name}.new"));
    fs::write(&new, text).unwrap();
    fs::rename(new, folder.join(name)).unwrap();
}

fn describe_list(place: &str, sessions: &Sessions) -> Vec<String> {
    let lines = sessions.iter().map(|entry| {
        let (id, title, state) = (entry.key.id(), &entry.title, entry.state);
        let archived = if entry.is_archived { "archived" } else { "" };
        format!("{place} {id} {state:?} {archived} {title}")
    });
    lines.collect()
}

fn describe_chat(chat: &ChatState) -> String {
    let turns = chat.turns.iter().rev().take(3).map(|turn| {
        let (id, state) = (&turn.id, turn.state);
        let (parts, letters) = (turn.response_parts.len(), text(turn).len());
        format!("{id} {state:?} {parts} parts {letters} letters")
    });
    let turns: Vec<String> = turns.collect();
    let running = chat.active_turn.as_ref().map(|turn| &turn.id);
    let waiting = chat.queued_messages.iter().flatten();
    let waiting: Vec<&str> = waiting.map(|it| it.id.as_str()).collect();
    format!("{turns:?} running {running:?} waiting {waiting:?}")
}

fn describe_extensions(place: &str, all: &[Listed]) -> String {
    let all = all.iter().map(|it| {
        let (name, status) = (&it.manifest.name, it.status);
        format!("{name} {} of {} {status:?}", it.version, it.newest)
    });
    format!("extensions {place} {:?}", all.collect::<Vec<_>>())
}

fn describe_automations(place: &str, all: &AutomationState) -> Vec<String> {
    let lines = all.entries.iter().map(|it| {
        let (id, name, is_on) = (&it.resource, &it.definition.title, it.definition.enabled);
        let runs = it.runs.iter().map(|run| (&run.resource, &run.lifecycle));
        let runs = runs.collect::<Vec<_>>();
        format!("automation {place} {id} {name} on: {is_on} runs: {runs:?}")
    });
    lines.collect()
}

/// Asks the hosts themselves, and says whether the window shows the same.
async fn compare(pair: &Pair) {
    let marks = pair.laptop.marks();
    let Ok(shown) = fs::read_to_string(marks.join(SHOWN)) else {
        return;
    };
    let list = async |place: &str, rig: &Rig| {
        let mut sessions = Sessions::new(HostId::here());
        sessions.replace(rig.client().await.list().await);
        describe_list(place, &sessions)
    };
    let mut expected = list("here", &pair.laptop).await;
    if shown.starts_with(BOTH) {
        expected.extend(list("there", &pair.server).await);
    }
    for (place, rig) in [("here", &pair.laptop), ("there", &pair.server)] {
        // The window only asks for them once a session is on the screen.
        if shown.contains(&format!("\nextensions {place} ")) {
            let mut client = rig.client().await;
            client.client.subscribe(EXTENSIONS, None).await.unwrap();
            let all = client.until("its extensions", |it| it.mirror.extensions.clone());
            expected.push(describe_extensions(place, &all.await.extensions));
        }
        if place == "here" || shown.starts_with(BOTH) {
            let mut client = rig.client().await;
            client.client.subscribe(AUTOMATIONS, None).await.unwrap();
            let all = client.until("its automations", |it| it.mirror.automations.clone());
            expected.extend(describe_automations(place, &all.await));
        }
    }
    expected.sort();
    expected.insert(0, if shown.starts_with(BOTH) { BOTH } else { ALONE }.into());
    if let Some(chat) = shown.lines().find(|line| line.starts_with("chat ")) {
        let words: Vec<&str> = chat.split(' ').collect();
        let rig = if words[1] == "here" {
            &pair.laptop
        } else {
            &pair.server
        };
        let talk = Talk {
            session: words[2].into(),
            chat: words[3].into(),
        };
        let mut client = rig.client().await;
        client.open(&talk, Some(20)).await;
        let state = describe_chat(client.chat(&talk));
        expected.push(format!(
            "chat {} {} {} {state}",
            words[1], words[2], words[3]
        ));
    }
    let expected = expected.join("\n");
    write(marks, EXPECTED, &expected);
    if expected == shown {
        write(marks, "agreed", "");
    }
}

/// Nobody types more than a few of these in a row.
const KEYS: &[&str] = &[
    "enter",
    "enter",
    "enter",
    "escape",
    "escape",
    "tab",
    "tab",
    "tab",
    "shift-tab",
    "space",
    "up",
    "down",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
    "backspace",
    "delete",
    "alt-up",
    "alt-down",
    "alt-c",
    "ctrl-a",
    "ctrl-z",
    "ctrl-shift-z",
    "ctrl-c",
    "ctrl-v",
    "ctrl-x",
    "ctrl-b",
    "ctrl-e",
    "ctrl-enter",
    "shift-enter",
    "ctrl-home",
    "ctrl-end",
    "ctrl-left",
    "ctrl-shift-left",
    "ctrl-backspace",
];

const WORDS: &[&str] = &[
    "hello ",
    "the server ",
    "e",
    "@",
    "/",
    "# ",
    "- ",
    "1. ",
    "```\n",
    "**bold** ",
    "*it* ",
    "`code` ",
    "~~no~~ ",
    "> ",
    "https://example.com ",
    "😀 ",
    "Привет ",
    "日本語 ",
    "e\u{301}",
    "\n",
    "\t",
    "~/",
    "/usr/",
    "..",
    "work",
    "website",
    "192.168.1.20",
    "K7QF-3M9T-XW2B-8HNC",
    "| a | b |\n|---|---|\n| 1 | 2 |\n",
    "\u{202e}back",
    "/kitchen.",
];

const ORDERS: &[&str] = &[
    "/kitchen.brew 2",
    "/kitchen.brew",
    "/kitchen.burn",
    "/kitchen.explain",
    "/kitchen.spill",
];

/// What the agent does with a prompt. `most` limits how long it is. If somebody has to type it, there's
/// nothing in it for extensions, because each letter takes a while.
fn steps(dice: &mut Dice, most: usize, is_typed: bool) -> Vec<Step> {
    let text = "A line with `code`, **bold** words and https://example.com in it.\n\n- One\n- Two\n\n\
                ```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
    let drawn = "```csv\nday,credits\nFri,4\nSat,18\n```\n\n";
    let long = [text, if is_typed { "" } else { drawn }].concat();
    let long = long.repeat(1 + dice.roll(most));
    let run = |dice: &mut Dice, ask: bool| {
        let id = Uuid::now_v7().to_string();
        let ms = dice.roll(3_000);
        let lines = dice.roll(200);
        call(
            "run",
            json!({ "id": id, "ms": ms, "lines": lines, "ask": ask }),
        )
    };
    let ext = |tool: &str, arguments: Value| {
        let arguments = arguments.to_string();
        call("ext", json!({ "tool": tool, "arguments": arguments }))
    };
    let mut steps = Vec::new();
    for _ in 0..dice.roll(most.min(5)) {
        steps.push(match dice.roll(if is_typed { 8 } else { 11 }) {
            0 | 1 => run(dice, true),
            2 | 3 => run(dice, false),
            4 => Step {
                think: "Let me think about this.".repeat(1 + dice.roll(most)),
                ..run(dice, false)
            },
            5 => Step {
                fail: 1,
                ..run(dice, false)
            },
            6 => call(
                "write",
                json!({ "path": "note.txt", "text": "Something\n" }),
            ),
            7 => call("read", json!({ "path": "note.txt" })),
            8 => ext("sepulkit.publish", json!({ "path": STUCK })),
            _ => ext("charts.costs", json!({ "days": 1 + dice.roll(8) })),
        });
    }
    steps.push(match dice.roll(8) {
        0 => Step {
            error: Some(Failure::Connection),
            ..Step::default()
        },
        1 => Step {
            error: Some(Failure::SignInNeeded),
            ..Step::default()
        },
        2 => Step {
            hang: true,
            ..say("It never comes to an end")
        },
        3..6 => Step {
            pieces: 1 + dice.roll(200),
            pause: dice.roll(40) as u64,
            ..say(&long)
        },
        _ => say("Done"),
    });
    steps
}

impl Driver {
    fn somewhere(&mut self, dice: &mut Dice) -> Point<Pixels> {
        let size = self.window(|window, _| window.viewport_size());
        let part = |dice: &mut Dice, all: Pixels| all * (dice.roll(1_000) as f32 / 1_000.0);
        point(part(dice, size.width), part(dice, size.height))
    }

    /// Does one thing, and says which one it was.
    fn do_something(&mut self, dice: &mut Dice) -> String {
        match dice.roll(36) {
            0..6 => {
                let with_keys = COMMANDS.iter().filter(|command| !command.keys.is_empty());
                let commands: Vec<_> = with_keys.filter(|it| it.name != "Quit").collect();
                let keys = dice.pick(&commands).keys[0];
                self.press(keys);
                keys.to_owned()
            }
            6..12 => {
                let keys = *dice.pick(KEYS);
                for _ in 0..1 + dice.roll(3) {
                    self.press_exactly(keys);
                }
                keys.to_owned()
            }
            12..15 => {
                let mut words = String::new();
                for _ in 0..1 + dice.roll(3) {
                    words.push_str(dice.pick(WORDS));
                }
                self.write(&words);
                format!("write {words:?}")
            }
            15 => {
                self.press("f6");
                // Each letter is a key of its own, and that takes a while.
                self.write(&prompt("A task", &steps(dice, 2, true)));
                let keys = *dice.pick(&["enter", "enter", "alt-enter"]);
                self.press(keys);
                format!("a task and {keys}")
            }
            16..21 => {
                let place = self.somewhere(dice);
                let count = 1 + dice.roll(8) / 7;
                self.click_at(place, MouseButton::Left, count);
                format!("{count} clicks at {place:?}")
            }
            21 => {
                let place = self.somewhere(dice);
                self.click_at(place, MouseButton::Right, 1);
                format!("a right click at {place:?}")
            }
            22 => {
                let position = self.somewhere(dice);
                let lines = dice.roll(4_000) as f32 - 2_000.0;
                let event = ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.0), px(lines))),
                    ..ScrollEvent::default()
                };
                self.window(|window, cx| {
                    window.render_frame(cx);
                    window.dispatch_event(PlatformInput::Scroll(event), cx);
                });
                format!("scrolls by {lines} at {position:?}")
            }
            24..27 => {
                let order = *dice.pick(ORDERS);
                self.press("f6");
                self.write(order);
                self.press("enter");
                order.to_owned()
            }
            27 => {
                let keys = *dice.pick(&["ctrl-shift-b", "ctrl-shift-y", "f9"]);
                self.press(keys);
                keys.to_owned()
            }
            28 => {
                let (extension, panel) = *dice.pick(PANELS);
                let name = PanelName {
                    extension: extension.into(),
                    panel: panel.into(),
                };
                let area = self.frame_now(|frame, _| frame.area().clone());
                self.window(|_, cx| area.update(cx, |area, cx| area.open(name, cx)));
                format!("opens the panel {panel} of {extension}")
            }
            29..32 => {
                let mut place = self.somewhere(dice);
                // That's where they are.
                let width = self.window(|window, _| window.viewport_size().width);
                place.x = width - place.x * 0.3;
                self.click_at(place, MouseButton::Left, 1);
                format!("a click at {place:?}")
            }
            32 => {
                let text = *dice.pick(&["e", "hello", "letters", "nowhere", "привет"]);
                self.press("ctrl-f");
                self.write(text);
                let keys = *dice.pick(&["enter", "shift-enter", "f3", "shift-f3", "escape"]);
                self.press(keys);
                format!("looks for {text} and {keys}")
            }
            23 => {
                self.send_from_elsewhere(&prompt("From elsewhere", &steps(dice, 60, false)));
                "somebody else sends a prompt".into()
            }
            33 | 34 => {
                self.press("ctrl-shift-r");
                let buttons = dice.roll(20);
                for _ in 0..buttons {
                    self.press_exactly("tab");
                }
                self.press_exactly("enter");
                format!("the button {buttons} of the automations")
            }
            _ => {
                let note = marks().join("project/note.txt");
                fs::write(&note, "Something").unwrap();
                let place = self.somewhere(dice);
                self.drop_files(&[note], |_| place);
                format!("drops a file at {place:?}")
            }
        }
    }

    /// For the session on the screen. Nobody waits for it.
    fn send_from_elsewhere(&mut self, text: &str) {
        let hosts = self.hosts();
        let message = message(text);
        let pane = self.frame_now(|frame, _| frame.pane().cloned());
        self.window(|_, cx| {
            let Some(pane) = pane.filter(|pane| !pane.read(cx).is_new()) else {
                return;
            };
            let pane = pane.read(cx);
            let (host, chat) = (hosts.read(cx).get(&pane.key.host), pane.chat.clone());
            if !host.can_change() {
                return;
            }
            let link = host.link.clone();
            let sent = async move {
                let id = Uuid::now_v7().to_string();
                let _ = link.prompt(&chat, &id, &message, When::Later).await;
            };
            cx.background_spawn(sent).detach();
        });
    }

    /// Without it, no key does anything. It may be gone for a moment, for example while a dialog
    /// closes.
    async fn until_focus(&mut self, what: &str) {
        let start = Instant::now();
        loop {
            // What has it may not be on the screen any more.
            let has_focus = self.window(|window, cx| {
                window.render_frame(cx);
                !window.context_stack().is_empty()
            });
            if has_focus {
                break;
            }
            if start.elapsed() > LONGEST_GAP {
                self.picture("no-focus");
                panic!("no key does anything after {what}");
            }
            self.wait(Duration::from_millis(10)).await;
            self.stay_until_the_end().await;
        }
    }
}

pub async fn walk(app: &mut Driver) {
    // Whoever does anything also closes the window at times.
    app.may_end.set(true);
    #[cfg(windows)]
    crate::windows::close_menus();
    let mut dice = Dice(number(SEED).unwrap());
    let longest = longest_walk();
    let seconds = longest / 8 + dice.number() % (longest * 7 / 8);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut steps = 0;
    while Instant::now() < end {
        let start = Instant::now();
        let what = app.do_something(&mut dice);
        crate::driver::trace(&format!("{what} ({:?})", start.elapsed()));
        app.stay_until_the_end().await;
        let took = start.elapsed();
        assert!(took < LONGEST_STEP, "it took {took:?}: {what}");
        // Some people go on at once.
        if dice.roll(2) == 0 {
            app.until_focus(&what).await;
        }
        steps += 1;
        let pause = *dice.pick(&[0, 1, 5, 20, 100]);
        app.wait(Duration::from_millis(pause)).await;
        app.stay_until_the_end().await;
        // Elsewhere, nobody can go to another window without a person.
        #[cfg(windows)]
        if dice.roll(40) == 0 {
            app.leave().await;
            let pause = dice.roll(3_000) as u64;
            crate::driver::trace(&format!("looks away for {pause} ms"));
            app.wait(Duration::from_millis(pause)).await;
            app.come_back().await;
        }
        #[cfg(windows)]
        if dice.roll(100) == 0 {
            let scale = *dice.pick(SCALES);
            crate::driver::trace(&format!("goes to a screen with {scale}"));
            app.window(|window, _| crate::desktop::set_scale(window, scale.parse().unwrap()));
        }
    }
    println!("{steps} steps");

    // Whatever has happened, the user can go on.
    tell_the_rig("calm");
    app.until_it("this computer", |frame, cx| {
        frame.hosts().read(cx).here().is_connected()
    })
    .await;
    for _ in 0..6 {
        app.press("escape");
        app.wait(Duration::from_millis(300)).await;
    }
    app.picture("after");
    app.agree().await;
    app.until_it("answer to everything in the panel", |frame, cx| {
        let area = frame.area().read(cx);
        area.panel(cx).is_none_or(|panel| {
            let panel = panel.read(cx);
            let shown = panel.shown();
            // One that nobody sees gets nothing new.
            let is_complete = shown.sheet.is_some() || shown.problem.is_some();
            !panel.is_waiting() && (is_complete || !area.is_visible())
        })
    })
    .await;
    app.until_it("end of the notifications", |frame, _| {
        frame.alerts().is_empty()
    })
    .await;
    app.until_it("way for a prompt to the agent", |frame, cx| {
        let pane = frame.pane().map(|pane| pane.read(cx));
        pane.is_none_or(|pane| pane.trouble().is_none())
    })
    .await;
    app.press("ctrl-n");
    app.until_pane("a page for a new session", |pane, cx| {
        pane.is_new() && pane.host(cx).id.is_here()
    })
    .await;
    if app.look(|pane, cx| pane.folder(cx).is_none()) {
        app.write(&project());
        app.press("enter");
        app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
            .await;
    }
    app.wait(Duration::from_millis(300)).await;
    if app.is_there("trust") {
        app.click("trust");
    }
    app.until_editor().await;
    app.press("ctrl-a");
    app.press("backspace");
    app.write("Still here");
    app.until_pane("what the user writes", |pane, cx| {
        draft(pane, cx) == "Still here"
    })
    .await;
}

fn shown(frame: &Frame, cx: &App) -> String {
    // The user may have given it another name.
    let place = |host: &Host| if host.id.is_here() { "here" } else { "there" };
    let hosts = frame.hosts().read(cx).iter();
    let mut lines: Vec<String> = hosts
        .flat_map(|host| describe_list(place(host), &host.sessions))
        .collect();
    let hosts = frame.hosts().read(cx).iter();
    lines.extend(hosts.filter_map(|host| {
        let mut known = frame.known_extensions().iter();
        let (_, known) = known.find(|(id, _)| *id == host.id)?;
        let known = known.read(cx);
        let is_there = known.has_arrived();
        is_there.then(|| describe_extensions(place(host), known.all()))
    }));
    let hosts = frame.hosts().read(cx).iter();
    lines.extend(hosts.flat_map(|host| {
        let all = host.automations.iter();
        all.flat_map(|all| describe_automations(place(host), all))
    }));
    lines.sort();
    let is_alone = frame.hosts().read(cx).iter().count() == 1;
    lines.insert(0, if is_alone { ALONE } else { BOTH }.into());
    if let Some(pane) = frame.pane() {
        let pane = pane.read(cx);
        let chat = pane.state(cx).map(|chat| {
            let (place, session) = (place(pane.host(cx)), &pane.key.session);
            let state = describe_chat(chat);
            format!("chat {place} {session} {} {state}", pane.chat)
        });
        lines.extend(chat);
    }
    lines.join("\n")
}

impl Driver {
    /// Waits until the window shows what the hosts say.
    async fn agree(&mut self) {
        self.until_it("the other device", |frame, cx| {
            let hosts = frame.hosts().read(cx);
            hosts
                .iter()
                .all(|host| host.is_connected() && host.sessions.is_complete)
        })
        .await;
        self.until_it("a chat", |frame, cx| {
            let pane = frame.pane().map(|pane| pane.read(cx));
            pane.is_none_or(|pane| pane.is_new() || pane.state(cx).is_some())
        })
        .await;
        let start = Instant::now();
        while !marks().join("agreed").exists() {
            let shown = self.frame_now(shown);
            if start.elapsed() > LONGEST_DOUBT {
                let expected = fs::read_to_string(marks().join(EXPECTED)).unwrap_or_default();
                let only = |a: &str, b: &str| {
                    let lines = a.lines().filter(|line| !b.lines().any(|it| it == *line));
                    lines.map(str::to_owned).collect::<Vec<_>>().join("\n")
                };
                panic!(
                    "only the window says:\n{}\nand only the hosts:\n{}",
                    only(&shown, &expected),
                    only(&expected, &shown)
                );
            }
            write(&marks(), SHOWN, &shown);
            self.wait(Duration::from_millis(300)).await;
        }
    }

    /// The user has closed the window. Then this process ends, and this doesn't return.
    async fn stay_until_the_end(&mut self) {
        if !self.is_open() {
            crate::driver::trace("the window is closed");
            self.wait(Duration::from_secs(60)).await;
        }
    }
}
