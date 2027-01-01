//! Somebody who works with the app for hours, as fast as it lets them.
//!
//! The rig says what comes next, and hears when it's done. Both are files in the folder of the host.

use std::{cell::Cell, collections::BTreeMap, fs, path::PathBuf, rc::Rc, time::Duration};

use ahp_types::state::TurnState;
use sepulkit_desktop::{
    host::News,
    view::{app::after_paint, hosts::Changed},
};
use sepulkit_tests::{
    allocated,
    dice::Dice,
    growth::median,
    script::{Step, call, prompt, say},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::time::Instant;

use super::agents::{picture, words};
use crate::{
    driver::{Driver, Times, number},
    rig::PATIENCE,
    tests::{delete, draft, into_the_text, is_called, marks, project, send, state_of},
};

/// What the rig wants, such as `work 12`.
pub const STAGE: &str = "stage.txt";
/// What has come of it.
pub const REPORT: &str = "person.json";

pub const SEED: &str = "SEPULKIT_SEED";

/// The sessions that are opened to see how long it takes. Like all titles that somebody looks for,
/// they're a single word: a search finds everything that has all of its words in it, and `01` is also
/// in `Round 001`.
pub fn familiar(number: usize) -> String {
    format!("familiar-{number:02}")
}

/// How the titles start that the person at the window uses in this round.
pub fn prefix(round: &str) -> String {
    format!("person-{round}-")
}

/// More than the app keeps, so opening them always means to ask the host.
pub const FAMILIAR: usize = 14;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub stage: String,
    /// The titles of the prompts that have got their answer, in sessions that are still there.
    pub prompts: Vec<String>,
    /// How long things have taken, in milliseconds.
    pub times: BTreeMap<String, f64>,
}

pub async fn live(app: &mut Driver) {
    allocated::tell_if_wanted();
    app.patience = PATIENCE;
    let mut dice = Dice(number(SEED).unwrap());
    app.until_it("the hosts", |frame, cx| {
        let mut hosts = frame.hosts().read(cx).iter();
        hosts.all(|host| host.is_connected())
    })
    .await;
    let mut last = String::new();
    loop {
        let stage = fs::read_to_string(marks().join(STAGE)).unwrap_or_default();
        if stage == last {
            // This is all that it does while nobody does anything.
            app.wait(Duration::from_secs(1)).await;
            continue;
        }
        last.clone_from(&stage);
        let mut report = Report {
            stage: stage.clone(),
            ..Report::default()
        };
        match stage.split_once(' ') {
            Some(("work", round)) => {
                let mut day = Day {
                    app,
                    dice: &mut dice,
                    prefix: prefix(round),
                    count: 0,
                    sessions: Vec::new(),
                    prompts: Vec::new(),
                };
                day.work().await;
                report.prompts = day.prompts;
            }
            Some(("measure", round)) => report.times = measure(app, round).await,
            _ => return,
        }
        let file = marks().join(REPORT);
        fs::write(file.with_extension("new"), json!(report).to_string()).unwrap();
        fs::rename(file.with_extension("new"), file).unwrap();
    }
}

#[derive(Clone, Copy)]
enum Act {
    Begin,
    /// On the other device, even if the network is bad.
    BeginThere,
    GoOn,
    Answer,
    Stop,
    SendLater,
    AttachPicture,
    ChooseModel,
    Rename,
    Archive,
    Delete,
    LookAround,
    LookForWord,
    WriteNothing,
    ChangeSize,
    OpenPages,
    HideList,
}

/// How often somebody does each of these in a round.
const ACTS: &[(Act, usize)] = &[
    (Act::Begin, 3),
    (Act::BeginThere, 1),
    (Act::GoOn, 5),
    (Act::Answer, 2),
    (Act::Stop, 2),
    (Act::SendLater, 1),
    (Act::AttachPicture, 2),
    (Act::ChooseModel, 2),
    (Act::Rename, 1),
    (Act::Archive, 1),
    (Act::Delete, 1),
    (Act::LookAround, 10),
    (Act::LookForWord, 3),
    (Act::WriteNothing, 3),
    (Act::ChangeSize, 1),
    (Act::OpenPages, 3),
    (Act::HideList, 1),
];

struct Day<'a> {
    app: &'a mut Driver,
    dice: &'a mut Dice,
    /// See [`prefix`].
    prefix: String,
    count: usize,
    /// The titles of the sessions that were begun today.
    sessions: Vec<String>,
    prompts: Vec<String>,
}

impl Day<'_> {
    async fn work(&mut self) {
        let acts = ACTS.iter();
        let acts = acts.flat_map(|(act, count)| std::iter::repeat_n(*act, *count));
        let mut acts: Vec<Act> = acts.collect();
        self.dice.shuffle(&mut acts);
        // The others need a session.
        self.begin().await;
        for act in acts {
            match act {
                Act::Begin => self.begin().await,
                Act::BeginThere => self.begin_there().await,
                Act::GoOn => {
                    self.find_any().await;
                    let reply = self.streamed();
                    self.ask(&[reply], TurnState::Complete).await;
                }
                Act::Answer => self.answer().await,
                Act::Stop => self.stop().await,
                Act::SendLater => self.send_later().await,
                Act::AttachPicture => self.attach_picture().await,
                Act::ChooseModel => self.choose_model().await,
                Act::Rename => self.rename().await,
                Act::Archive => self.archive().await,
                Act::Delete => self.delete().await,
                Act::LookAround => self.look_around().await,
                Act::LookForWord => self.look_for_word().await,
                Act::WriteNothing => self.write_nothing().await,
                Act::ChangeSize => {
                    self.app.press("ctrl-=");
                    self.app.wait(Duration::from_millis(300)).await;
                    self.app.press("ctrl-0");
                }
                Act::OpenPages => {
                    let keys = *self.dice.pick(&["f1", "ctrl-,", "ctrl-shift-d"]);
                    self.app.press(keys);
                    self.app.wait(Duration::from_millis(400)).await;
                    self.app.press("escape");
                    self.app.wait(Duration::from_millis(400)).await;
                }
                Act::HideList => {
                    self.app.press("ctrl-shift-l");
                    self.app.wait(Duration::from_millis(300)).await;
                    self.app.press("ctrl-shift-l");
                }
            }
        }
    }

    fn next_title(&mut self) -> String {
        self.count += 1;
        format!("{}{:02}", self.prefix, self.count)
    }

    fn streamed(&mut self) -> Step {
        let paragraphs = 2 + self.dice.roll(6);
        Step {
            say: words(self.dice, paragraphs),
            pieces: 80,
            pause: 10,
            ..Step::default()
        }
    }

    async fn begin(&mut self) {
        turn_to_new_page(self.app).await;
        let title = self.next_title();
        let reply = self.streamed();
        send(self.app, &title, &[reply]).await;
        self.until_answered(&title, TurnState::Complete).await;
        self.prompts.push(title.clone());
        self.sessions.push(title);
    }

    async fn begin_there(&mut self) {
        self.app.press("ctrl-shift-n");
        self.app
            .until_pane("page for the other device", |pane, cx| {
                pane.is_new() && !pane.host(cx).id.is_here()
            })
            .await;
        if self.app.look(|pane, cx| pane.folder(cx).is_none()) {
            self.app.until_there(("found", 0_usize)).await;
            self.app.press("enter");
        }
        self.app
            .until_pane("folder", |pane, cx| pane.folder(cx).is_some())
            .await;
        self.app.until_editor().await;
        for _ in 0..2 {
            let reply = self.streamed();
            self.ask(&[reply], TurnState::Complete).await;
        }
    }

    /// Sends a prompt in the session on the screen, and waits for the end of its turn.
    async fn ask(&mut self, steps: &[Step], end: TurnState) {
        let title = self.next_title();
        send(self.app, &title, steps).await;
        self.until_answered(&title, end).await;
        self.prompts.push(title);
    }

    async fn until_answered(&mut self, title: &str, end: TurnState) {
        let what = format!("the end of {title}");
        self.app
            .until_chat(&what, |chat| {
                let last = chat.turns.last();
                let is_it = |text: &str| text.lines().any(|line| line.trim() == title);
                chat.active_turn.is_none()
                    && last.is_some_and(|turn| is_it(&turn.message.text) && turn.state == end)
            })
            .await;
    }

    /// Goes to one of today's sessions, as if the user were looking for it.
    async fn find_any(&mut self) -> String {
        let title = self.dice.pick(&self.sessions).clone();
        find(self.app, &title).await;
        self.app.until_editor().await;
        self.app
            .until_pane("a chat", |pane, cx| pane.state(cx).is_some())
            .await;
        title
    }

    async fn answer(&mut self) {
        self.find_any().await;
        let title = self.next_title();
        let ask = |id: String| call("run", json!({ "id": id, "ms": 20, "ask": true }));
        let steps = [
            ask(format!("{title}-yes")),
            ask(format!("{title}-no")),
            say("Fine."),
        ];
        send(self.app, &title, &steps).await;
        for is_allowed in [true, false] {
            let what = "a question";
            self.app
                .until_pane(what, |pane, cx| pane.is_asking(cx))
                .await;
            self.app.answer(is_allowed).await;
        }
        self.until_answered(&title, TurnState::Complete).await;
        self.prompts.push(title);
    }

    async fn stop(&mut self) {
        self.find_any().await;
        let title = self.next_title();
        let reply = Step {
            hang: true,
            ..self.streamed()
        };
        send(self.app, &title, &[reply]).await;
        self.app
            .until_chat("work", |chat| {
                let turn = chat.active_turn.as_ref();
                turn.is_some_and(|turn| !turn.response_parts.is_empty())
            })
            .await;
        let time = 100 + self.dice.below(900);
        self.app.wait(Duration::from_millis(time)).await;
        self.app.press("ctrl-shift-backspace");
        self.until_answered(&title, TurnState::Cancelled).await;
        self.prompts.push(title);
    }

    async fn send_later(&mut self) {
        self.find_any().await;
        let first = self.next_title();
        let slow = call("run", json!({ "id": first, "ms": 1_500 }));
        send(self.app, &first, &[slow, say("Done.")]).await;
        self.app
            .until_chat("work", |chat| chat.active_turn.is_some())
            .await;
        let second = self.next_title();
        self.app.write(&prompt(&second, &[say("Done, too.")]));
        self.app.press("alt-enter");
        self.until_answered(&second, TurnState::Complete).await;
        self.prompts.extend([first, second]);
    }

    async fn attach_picture(&mut self) {
        self.find_any().await;
        let file = PathBuf::from(project()).join("dropped.png");
        fs::write(&file, picture(self.dice, 400, 300)).unwrap();
        self.app.drop_files(&[file], into_the_text);
        self.app.write("\n");
        self.ask(&[say("I see.")], TurnState::Complete).await;
    }

    async fn choose_model(&mut self) {
        self.find_any().await;
        let model = self.app.look(|pane, cx| pane.model(cx).map(|it| it.id));
        self.app.press("ctrl-m");
        self.app.wait(Duration::from_millis(200)).await;
        self.app.press(match model.as_deref() {
            Some("scripted-small") => "up",
            _ => "down",
        });
        self.app.press("enter");
        self.app
            .until_pane("another model", |pane, cx| {
                pane.model(cx).map(|it| it.id) != model
            })
            .await;
        self.app.until_editor().await;
        self.ask(&[say("With this one.")], TurnState::Complete)
            .await;
    }

    async fn rename(&mut self) {
        let title = self.find_any().await;
        let new = format!("{title} again");
        self.app.press("f2");
        self.app.wait(Duration::from_millis(200)).await;
        self.app.write(&new);
        self.app.press("enter");
        self.app
            .until_pane("another name", |pane, cx| is_called(pane, &new, cx))
            .await;
        self.sessions.retain(|it| *it != title);
        self.sessions.push(new);
    }

    async fn archive(&mut self) {
        let title = self.find_any().await;
        for is_there in [false, true] {
            self.app.press("ctrl-shift-a");
            self.app
                .until_it("a change of the list", |frame, cx| {
                    state_of(frame, &title, cx).is_some() == is_there
                })
                .await;
        }
    }

    async fn delete(&mut self) {
        // The others still need one.
        self.begin().await;
        let title = self.sessions.pop().unwrap();
        self.prompts.pop();
        self.app.wait(Duration::from_millis(300)).await;
        delete(self.app).await;
        self.app
            .until_it("one session less", |frame, cx| {
                state_of(frame, &title, cx).is_none()
            })
            .await;
    }

    /// Goes to a session that has nothing to do with this person. Returns whether there's one.
    async fn visit(&mut self) -> bool {
        let roll = self.dice.number();
        let key = self.app.frame_now(|frame, cx| {
            let entries = frame.hosts().read(cx).entries();
            let is_foreign =
                |title: &str| !title.starts_with("person") && !title.starts_with("familiar");
            let foreign = entries.filter(|entry| is_foreign(&entry.title) && !entry.is_archived);
            let keys: Vec<_> = foreign.map(|entry| entry.key.clone()).collect();
            let at = roll.checked_rem(keys.len() as u64)?;
            Some(keys[at as usize].clone())
        });
        let Some(key) = key else { return false };
        let frame = self.app.frame.clone();
        self.app
            .window(|window, cx| frame.update(cx, |frame, cx| frame.open(key, window, cx)));
        // The other device may be away at the moment.
        for _ in 0..100 {
            let is_there = self.app.frame_now(|frame, cx| {
                let pane = frame.pane().map(|pane| pane.read(cx));
                pane.is_some_and(|pane| pane.state(cx).is_some())
            });
            if is_there {
                break;
            }
            self.app.wait(Duration::from_millis(20)).await;
        }
        true
    }

    /// Reads in such a session.
    async fn look_around(&mut self) {
        if !self.visit().await {
            return;
        }
        self.app.press("f6");
        for _ in 0..8 {
            let keys = *self
                .dice
                .pick(&["pageup", "pageup", "pagedown", "home", "end", "down"]);
            self.app.press_exactly(keys);
            self.app.wait(Duration::from_millis(60)).await;
        }
        self.app.press_exactly("end");
        self.app.press("f6");
    }

    /// Looks for a word in such a session. For that, all of it is loaded.
    async fn look_for_word(&mut self) {
        if !self.visit().await {
            return;
        }
        self.app.press("ctrl-f");
        self.app.write("a");
        for keys in ["enter", "enter", "shift-enter", "f3", "f3"] {
            self.app.wait(Duration::from_millis(200)).await;
            self.app.press_exactly(keys);
        }
        self.app.press("escape");
        self.app.press("f6");
        self.app.press_exactly("end");
        self.app.press("f6");
    }

    async fn write_nothing(&mut self) {
        self.find_any().await;
        let text = words(self.dice, 1);
        for letter in text.chars().take(80) {
            self.app.write(&letter.to_string());
            self.app.wait(Duration::from_millis(8)).await;
        }
        clear(self.app).await;
    }
}

/// Where a new session starts, in the folder of the others.
async fn turn_to_new_page(app: &mut Driver) {
    app.press("ctrl-n");
    app.until_pane("page for a new session", |pane, _| pane.is_new())
        .await;
    if app.look(|pane, cx| pane.folder(cx).is_none()) {
        app.write(&project());
        app.press("enter");
    }
    app.until_pane("folder", |pane, cx| pane.folder(cx).is_some())
        .await;
    app.until_editor().await;
}

async fn clear(app: &mut Driver) {
    app.press("ctrl-a");
    app.press("backspace");
    app.until_pane("empty prompt", |pane, cx| draft(pane, cx).is_empty())
        .await;
}

async fn find(app: &mut Driver, title: &str) {
    app.press("ctrl-k");
    app.write(title);
    app.press("enter");
    app.until_pane(title, |pane, cx| is_called(pane, title, cx))
        .await;
}

/// How long people wait.
async fn measure(app: &mut Driver, round: &str) -> BTreeMap<String, f64> {
    let mut times = BTreeMap::new();
    let mut note = |name: &str, all: Vec<Duration>| {
        let all = all.iter().map(|time| time.as_secs_f64() * 1e3);
        times.insert(name.to_owned(), median(all));
    };
    // While a reply comes in. This session is another one in each round.
    turn_to_new_page(app).await;
    let title = format!("{}measures", prefix(round));
    let long = Step {
        say: words(&mut Dice(7), 60),
        pieces: 500,
        pause: 10,
        ..Step::default()
    };
    send(app, &title, &[long]).await;
    app.until_chat("the reply", |chat| {
        let turn = chat.active_turn.as_ref();
        turn.is_some_and(|turn| !turn.response_parts.is_empty())
    })
    .await;
    note("Type while a reply comes in", type_letters(app).await);
    app.until_chat("the end", |chat| chat.active_turn.is_none())
        .await;
    clear(app).await;

    note("Open a session", open(app).await);
    let switches = Times::default();
    for _ in 0..20 {
        app.time("ctrl-tab", &switches);
        app.wait(Duration::from_millis(60)).await;
    }
    note("Switch between open sessions", switches.take());
    app.until_editor().await;
    note("Type", type_letters(app).await);
    clear(app).await;
    times
}

async fn type_letters(app: &mut Driver) -> Vec<Duration> {
    let times = Times::default();
    for _ in 0..60 {
        app.time("x", &times);
        app.wait(Duration::from_millis(45)).await;
    }
    app.wait(Duration::from_millis(200)).await;
    times.take()
}

/// Opens the familiar sessions, always in the same order. So these are the ones that the app has
/// while nobody does anything.
async fn open(app: &mut Driver) -> Vec<Duration> {
    let times = Times::default();
    let start = Rc::new(Cell::new(Instant::now()));
    let heard = {
        let (start, times) = (start.clone(), times.clone());
        let hosts = app.hosts();
        app.window(|window, cx| {
            window.subscribe(&hosts, cx, move |_, changed: &Changed, window, _| {
                if let News::Opened(_) = changed.news {
                    let (start, times) = (start.get(), times.clone());
                    after_paint(window, move || times.borrow_mut().push(start.elapsed()));
                }
            })
        })
    };
    for number in 1..=FAMILIAR {
        let title = familiar(number);
        app.press("ctrl-k");
        app.write(&title);
        start.set(Instant::now());
        app.press("enter");
        app.until_pane(&title, |pane, cx| {
            is_called(pane, &title, cx) && pane.state(cx).is_some()
        })
        .await;
        app.wait(Duration::from_millis(100)).await;
    }
    drop(heard);
    assert!(times.borrow().len() >= FAMILIAR - 1, "{times:?}");
    times.take()
}
