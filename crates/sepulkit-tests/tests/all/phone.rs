//! The Android app without its screen. The test plays the part of Kotlin: it knows nothing but what
//! comes over the border as JSON, and does what a user would do with it.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, Instant},
};

use sepulkit_desktop::{key::SessionKey, work::When};
use sepulkit_link::{
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    remote::{address::Address, invitation::Invitation},
};
use sepulkit_mobile::{
    message::{
        self, Alerts, Attached, Choice, Connection, Folders, List, Model, Notice, NoticeKind,
        Order, Pairing, Picture, Ready, Section, Seen, Show, State, Way,
    },
    phone::{Phone, Start},
    rows::{Content, Row},
};
use sepulkit_tests::script::{Step, call, prompt, say};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

use crate::{
    pair::{self, Line, Weather},
    rig::{PATIENCE, Rig, Talk, wait_until},
};

/// What Kotlin knows, and what it would draw.
#[derive(Default)]
struct Screen {
    hosts: Vec<message::Host>,
    pairing: Option<Pairing>,
    list: List,
    models: Vec<Model>,
    folders: Option<Folders>,
    /// A new session, and its folder.
    begun: Option<(SessionKey, String)>,
    talks: HashMap<String, Conversation>,
    /// With the most pixels that they were asked for.
    pictures: HashMap<(String, Option<u32>), Picture>,
    notices: Vec<Notice>,
    /// What it has rung for.
    rings: Vec<(NoticeKind, String)>,
    is_awake: bool,
    checks: usize,
    problems: Vec<String>,
    not_saved: Option<String>,
}

#[derive(Default)]
struct Conversation {
    about: message::Talk,
    rows: Vec<Row>,
    ready: HashMap<u32, Ready>,
    draft: String,
    /// The pictures that belong to it, and the file that became one the last time.
    attached: Vec<Attached>,
    done: Option<PathBuf>,
    /// Where it was told to go.
    place: Option<message::Place>,
}

impl Screen {
    fn take(&mut self, show: Show) {
        let name = |session: &SessionKey| session.session.clone();
        match show {
            Show::Hosts { hosts } => self.hosts = hosts,
            Show::Pairing { state } => self.pairing = Some(state),
            Show::List { list } => self.list = list,
            Show::Models { models, .. } => self.models = models,
            Show::Folders { folders, .. } => self.folders = Some(folders),
            Show::Begun { session, folder } => self.begun = Some((session, folder)),
            Show::Talk { session, talk } => {
                self.talks.entry(name(&session)).or_default().about = *talk;
            }
            Show::Rows {
                session,
                is_new,
                changes,
                place,
            } => {
                let talk = self.talks.entry(name(&session)).or_default();
                if is_new {
                    talk.rows.clear();
                }
                for change in changes {
                    let old = change.at..change.at + change.remove;
                    talk.rows.splice(old, change.rows);
                }
                talk.place = place.or(talk.place);
            }
            Show::Ready {
                session,
                question,
                ready,
            } => {
                let talk = self.talks.entry(name(&session)).or_default();
                talk.ready.insert(question, ready);
            }
            Show::Draft { session, text } => {
                self.talks.entry(name(&session)).or_default().draft = text;
            }
            Show::Attached {
                session,
                images,
                done,
            } => {
                let talk = self.talks.entry(name(&session)).or_default();
                talk.attached = images;
                talk.done = done.or(talk.done.take());
            }
            Show::Image {
                image,
                most,
                picture,
            } => {
                self.pictures.insert((image, most), picture);
            }
            Show::Returned { session, text } => {
                let talk = self.talks.entry(name(&session)).or_default();
                talk.draft = text;
            }
            Show::Notice { notice } => {
                if notice.rings {
                    self.rings.push((notice.kind, notice.title.clone()));
                }
                self.notices.retain(|it| it.session != notice.session);
                self.notices.push(notice);
            }
            Show::NoticeOver { session } => self.notices.retain(|it| it.session != session),
            Show::Awake { is_needed } => self.is_awake = is_needed,
            Show::Checked => self.checks += 1,
            Show::Problem { text } => self.problems.push(text),
            Show::NotSaved { problem } => self.not_saved = problem,
            Show::Crashed => panic!("the core has crashed"),
        }
    }
}

struct App {
    phone: Option<Phone>,
    shows: Receiver<String>,
    screen: Screen,
    folder: TempDir,
}

/// The user of a server wants to let another device in.
async fn show_code(server: &Rig, rights: Rights) -> String {
    let there = server.client().await;
    let params = StartPairing {
        channel: DEVICES.into(),
        rights,
    };
    let code: PairingCode = there.client.request(PAIR, params).await.unwrap();
    code.code
}

/// Android may delete what's in here.
const PICTURES: &str = "cache";

fn start(folder: PathBuf) -> (Phone, Receiver<String>) {
    let (sender, shows) = channel();
    let start = Start {
        pictures: folder.join(PICTURES),
        folder,
        name: "phone".into(),
        version: "1".into(),
    };
    let show = move |show: Show| {
        let _ = sender.send(serde_json::to_string(&show).unwrap());
    };
    (Phone::start(start, show).unwrap(), shows)
}

impl App {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let (phone, shows) = start(folder.path().to_owned());
        let app = Self {
            phone: Some(phone),
            shows,
            screen: Screen::default(),
            folder,
        };
        app.order(Order::Look { is_visible: true });
        app
    }

    /// Paired with a server, whose user has shown it a code.
    async fn paired(server: &Rig, line: &Line, rights: Rights) -> Self {
        let mut app = Self::new();
        app.order(Order::Pair {
            address: line.address.to_string(),
            code: show_code(server, rights).await.to_lowercase(),
        });
        app.until_paired();
        app
    }

    fn until_paired(&mut self) {
        self.until("the other device", |screen| {
            matches!(screen.pairing, Some(Pairing::Done { .. })).then_some(())
        });
        self.until_there();
    }

    fn end(&mut self) {
        // It waits for a moment, and a test isn't allowed to do that.
        let phone = self.phone.take();
        let _ = std::thread::spawn(move || drop(phone)).join();
    }

    /// Android ends the app, and the user starts it again.
    fn restart(&mut self) {
        self.restart_in_the_pocket();
        self.order(Order::Look { is_visible: true });
    }

    /// Android ends the app and starts it again, and nobody looks. Only what's on the disk at that
    /// moment is still there, whatever the old one does while it ends.
    fn restart_in_the_pocket(&mut self) {
        let folder = tempfile::tempdir().unwrap();
        copy(self.folder.path(), folder.path());
        self.end();
        let (phone, shows) = start(folder.path().to_owned());
        (self.phone, self.shows, self.screen) = (Some(phone), shows, Screen::default());
        self.folder = folder;
    }

    /// The user puts the phone away, and it falls asleep.
    fn put_into_the_pocket(&mut self) {
        self.order(Order::Listen { always: true });
        self.order(Order::Look { is_visible: false });
        self.until("sleep", |screen| {
            let host = screen.hosts.first()?;
            let is_silent = host.connection != Connection::There && !screen.is_awake;
            (is_silent && host.alerts == Alerts::On).then_some(())
        });
    }

    fn until_there(&mut self) {
        self.until("a connection", |screen| {
            let host = screen.hosts.first()?;
            (host.connection == Connection::There).then_some(())
        });
    }

    /// Before that, what the user has written could still get lost.
    fn wait_until_saved(&self, is_it: impl Fn(&str) -> bool) {
        self.wait_for_file("app/drafts", is_it);
    }

    /// The same for what the user knows about.
    fn wait_until_heard(&self, is_it: impl Fn(&str) -> bool) {
        self.wait_for_file("app/heard", is_it);
    }

    fn wait_for_file(&self, folder: &str, is_it: impl Fn(&str) -> bool) {
        let folder = self.folder.path().join(folder);
        wait_until("the disk", || {
            let files = fs::read_dir(&folder).into_iter().flatten().flatten();
            // It doesn't count before it has its final name.
            let files = files.filter(|file| file.path().extension().is_some_and(|it| it == "json"));
            let mut texts = files.filter_map(|file| fs::read_to_string(file.path()).ok());
            texts.any(|text| is_it(&text))
        });
    }

    fn order(&self, order: Order) {
        // This is how it comes from Kotlin.
        let json = serde_json::to_string(&order).unwrap();
        let order = serde_json::from_str(&json).unwrap();
        self.phone.as_ref().unwrap().order(order);
    }

    fn until<T>(&mut self, what: &str, look: impl Fn(&Screen) -> Option<T>) -> T {
        let start = Instant::now();
        loop {
            if let Some(found) = look(&self.screen) {
                return found;
            }
            let rest = PATIENCE.saturating_sub(start.elapsed());
            match self.shows.recv_timeout(rest) {
                Ok(json) => self.screen.take(serde_json::from_str(&json).unwrap()),
                Err(RecvTimeoutError::Timeout) => panic!("waited too long for {what}"),
                Err(RecvTimeoutError::Disconnected) => panic!("it has ended before {what}"),
            }
        }
    }

    fn key(&self, talk: &Talk) -> SessionKey {
        SessionKey::new(&self.screen.hosts[0].id, &talk.session)
    }

    fn open(&mut self, talk: &Talk) {
        self.order(Order::Open {
            session: self.key(talk),
            folder: None,
        });
        self.until("the conversation", |screen| {
            let talk = screen.talks.get(&talk.session)?;
            (!talk.rows.is_empty() || !talk.about.is_coming).then_some(())
        });
    }

    fn send(&self, talk: &Talk, text: &str, when: When) {
        self.order(Order::Send {
            session: self.key(talk),
            text: text.into(),
            when,
        });
    }

    /// The user adds a picture to what they're writing.
    fn attach(&mut self, talk: &Talk, name: &str, content: &[u8]) {
        let file = self.folder.path().join(Uuid::now_v7().to_string());
        fs::write(&file, content).unwrap();
        let session = self.key(talk);
        self.order(Order::Attach {
            session,
            file: file.clone(),
            name: Some(name.into()),
            media_type: "image/png".into(),
            width: 3,
            height: 2,
        });
        self.until(name, |screen| {
            let talk = &screen.talks[&talk.session];
            (talk.done.as_ref() == Some(&file)).then_some(())
        });
        assert!(!file.exists());
        let attached = self.screen.talks[&talk.session].attached.last().unwrap();
        assert_eq!(attached.name.as_deref(), Some(name));
    }

    /// The user sees this image, so it gets loaded.
    fn image(&mut self, talk: &Talk, image: &str, most: Option<u32>) -> Result<Vec<u8>, String> {
        let wish = (image.to_owned(), most);
        self.screen.pictures.remove(&wish);
        self.order(Order::LoadImage {
            session: self.key(talk),
            image: image.into(),
            most,
        });
        let picture = self.until("an image", |screen| screen.pictures.get(&wish).cloned());
        match picture {
            Picture::There { file } => Ok(fs::read(file).unwrap()),
            Picture::Failed { problem } => Err(problem),
        }
    }

    /// Everything that a conversation says.
    fn words(&self, talk: &Talk) -> String {
        let rows = &self.screen.talks[&talk.session].rows;
        let words = rows.iter().map(|row| words(&row.content));
        words.collect::<Vec<_>>().join("\n")
    }

    /// The agent has said this. The script of a prompt has the same words, so prompts don't count.
    fn wait_for_words(&mut self, talk: &Talk, wanted: &str) {
        self.until(wanted, |screen| {
            let rows = &screen.talks.get(&talk.session)?.rows;
            let mut said = rows
                .iter()
                .filter(|row| !matches!(row.content, Content::Prompt { .. }));
            said.any(|row| words(&row.content).contains(wanted))
                .then_some(())
        });
    }

    /// The rows without their numbers.
    fn rows(&self, talk: &Talk) -> Vec<String> {
        let rows = self.screen.talks[&talk.session].rows.iter();
        let rows = rows.map(|row| format!("{} {} {:?}", row.gap, row.level, row.content));
        rows.collect()
    }

    /// The user looks at all of a question, and then at its buttons until they count.
    fn read_question(&mut self, talk: &Talk) -> (u32, u32) {
        let (question, rows) = self.until("a question", |screen| {
            let rows = &screen.talks.get(&talk.session)?.rows;
            let last = rows.iter().rposition(|row| {
                matches!(&row.content, Content::Choice { known, answer: None, .. }
                    if *known == sepulkit_mobile::rows::Known::All)
            })?;
            let first = rows[..last]
                .iter()
                .rposition(|row| matches!(row.content, Content::Question { .. }))?;
            let ids = rows[first..=last].iter().map(|row| row.id);
            Some((rows[last].id, ids.collect::<Vec<_>>()))
        });
        let seen = rows.into_iter().map(|row| Seen {
            row,
            height: 40.0,
            space: 0.0,
            start: 0.0,
            end: 40.0,
        });
        self.order(Order::Watch {
            session: self.key(talk),
            question,
            buttons: Some((10.0, 500.0)),
            rows: seen.collect(),
            is_watched: true,
        });
        let ticket = self.until("buttons that count", |screen| {
            match screen.talks[&talk.session].ready.get(&question)? {
                Ready::Now { ticket } => Some(*ticket),
                _ => None,
            }
        });
        (question, ticket)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.end();
    }
}

fn copy(from: &Path, to: &Path) {
    for file in fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (file.path(), to.join(file.file_name()));
        if from.is_dir() {
            fs::create_dir(&to).unwrap();
            copy(&from, &to);
        } else {
            // The app may be about to replace it.
            let _ = fs::copy(from, to);
        }
    }
}

fn words(content: &Content) -> String {
    match content {
        Content::Prompt { text, .. }
        | Content::Text { text, .. }
        | Content::Code { text, .. }
        | Content::Caption { text }
        | Content::Box { text, .. }
        | Content::Diff { text, .. }
        | Content::Remark { text, .. }
        | Content::Failure { text, .. } => text.text.clone(),
        Content::Line { title, note, .. } => format!("{} {note}", title.text),
        Content::Question { title, reason, .. } => format!("{title} {}", reason.text),
        _ => String::new(),
    }
}

async fn server() -> (Rig, Line) {
    let (server, line) = pair::server().await;
    server.start_host();
    (server, line)
}

/// The camera has read the code of a computer, and where it can be reached. Not every one of these
/// places works from here.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_pairs_with_what_its_camera_reads() {
    let (server, line) = server().await;
    let mut app = App::new();
    app.order(Order::PairWith {
        invitation: "SEPULKIT PAIR/NO CODE".into(),
    });
    let problem = app.until("a reason", |screen| match &screen.pairing {
        Some(Pairing::Failed { problem }) => Some(problem.clone()),
        _ => None,
    });
    assert!(problem.contains("code"), "{problem}");
    let code = show_code(&server, Rights::Full).await;
    let addresses = [Address::new("127.0.0.1", 1), line.address.clone()];
    let invitation = Invitation::new(code.parse().unwrap(), addresses);
    app.order(Order::PairWith {
        invitation: invitation.to_string(),
    });
    app.until_paired();
}

/// Agents can't work on a computer where nobody is signed in, and maybe nobody is there to do it.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_signs_its_computer_in() {
    let (server, line) = server().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let need = |app: &mut App, has_code: bool| {
        app.until("what the computer needs", |screen| {
            let need = screen.hosts[0].need.clone();
            need.filter(|need| need.code.is_some() == has_code)
        })
    };
    let missing = need(&mut app, false);
    assert!(missing.title.contains("aren't signed in on"), "{missing:?}");
    let [sign_in] = &missing.ways[..] else {
        panic!("{missing:?}");
    };
    let host = app.screen.hosts[0].id.clone();
    app.order(Order::Settle {
        host,
        way: sign_in.way,
    });
    let code = need(&mut app, true);
    assert_eq!(code.code.as_deref(), Some("ABCD-1234"));
    assert_eq!(code.page.unwrap().address, "https://example.com/device");
    app.until("that all is well", |screen| {
        screen.hosts[0].need.is_none().then_some(())
    });
    assert_eq!(app.screen.problems, [""; 0]);
}

/// The first thing that somebody does with the app: they pair the phone, see their sessions, read
/// one, answer, and allow something.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_can_do_what_matters_most() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there
        .ask(&talk, &prompt("Hello", &[say("**Hi**, `you`.")]))
        .await;

    let mut app = App::paired(&server, &line, Rights::Full).await;
    assert!(app.screen.hosts[0].can_change);
    let session = app.until("the session", |screen| {
        screen.list.sessions.first().cloned()
    });
    assert_eq!((&*session.title, session.section), ("Hello", Section::New));
    app.open(&talk);
    app.wait_for_words(&talk, "Hi, you.");
    // Whoever has it on the screen has seen it.
    app.until("that it isn't new any more", |screen| {
        (screen.list.sessions[0].section == Section::Rest).then_some(())
    });

    let write = call(
        "write",
        json!({ "path": "a.txt", "content": "from the phone" }),
    );
    app.send(
        &talk,
        &prompt("Write it", &[write, say("It's done.")]),
        When::Now,
    );
    app.wait_for_words(&talk, "The agent wants to write a file");
    app.until("that it needs the user", |screen| {
        (screen.list.sessions[0].section == Section::NeedsYou).then_some(())
    });
    for part in ["a.txt", "from the phone"] {
        assert!(app.words(&talk).contains(part), "all of it is there");
    }
    let (question, ticket) = app.read_question(&talk);
    app.order(Order::Answer {
        session: app.key(&talk),
        question,
        ticket,
        allow: true,
    });
    app.wait_for_words(&talk, "It's done.");
    let written = fs::read_to_string(server.project().join("a.txt"));
    assert_eq!(written.unwrap(), "from the phone");
    assert_eq!(app.screen.problems, [""; 0]);
}

/// The phone gets changes and not whole conversations. In the end, it has to show the same.
#[tokio::test(flavor = "multi_thread")]
async fn following_a_conversation_is_the_same_as_opening_it() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let run = |id: &str| call("run", json!({ "id": id, "lines": 30, "ms": 50 }));
    let long = Step {
        think: "Let me think about it.".into(),
        say: "# Title\n\n- one\n- two\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"
            .repeat(20),
        pieces: 60,
        pause: 5,
        ..run("e")
    };
    let broken = Step {
        fail: 1,
        ..long.clone()
    };
    let steps = [
        run("a"),
        run("b"),
        run("c"),
        run("d"),
        long,
        say("The end."),
    ];
    app.send(&talk, &prompt("Work", &steps), When::Now);
    app.send(
        &talk,
        &prompt("More", &[broken, say("Really.")]),
        When::Later,
    );
    app.wait_for_words(&talk, "Really.");
    // The phone knows that the turn is over before it has the last rows.
    app.until("the end", |screen| {
        let talk = &screen.talks[&talk.session];
        let is_last = matches!(talk.rows.last()?.content, Content::Footer { .. });
        (is_last && talk.about.turn.is_none()).then_some(())
    });
    let followed = app.rows(&talk);
    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    app.wait_for_words(&talk, "Really.");
    let opened = app.rows(&talk);
    for (followed, opened) in followed.iter().zip(&opened) {
        assert_eq!(followed, opened);
    }
    assert_eq!(followed.len(), opened.len());
}

/// A finger can be faster than the eye.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_allowed_that_nobody_has_read() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(&talk, &prompt("Write it", &[write]), When::Now);
    let question = app.until("a question", |screen| {
        let rows = &screen.talks.get(&talk.session)?.rows;
        let mut rows = rows.iter();
        rows.find(|row| matches!(row.content, Content::Choice { .. }))
            .map(|row| row.id)
    });
    let session = app.key(&talk);
    let answer = |ticket| Order::Answer {
        session: session.clone(),
        question,
        ticket,
        allow: true,
    };
    app.order(answer(0));
    app.until("a reason", |screen| screen.problems.first().cloned());
    assert!(!server.project().join("a.txt").exists());
    let (_, ticket) = app.read_question(&talk);
    app.order(answer(ticket + 1));
    app.until("another reason", |screen| screen.problems.get(1).cloned());
    app.order(answer(ticket));
    wait_until("the file", || server.project().join("a.txt").exists());
}

/// If the computer is out of reach, an answer would only count much later, when nobody expects it any
/// more. So it doesn't count, and the user gets to know that at once.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_allowed_while_nobody_can_hear_it() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(&talk, &prompt("Write it", &[write]), When::Now);
    let session = app.key(&talk);
    let answer = |(question, ticket)| Order::Answer {
        session: session.clone(),
        question,
        ticket,
        allow: true,
    };
    let read = app.read_question(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection == Connection::Away).then_some(())
    });
    app.order(answer(read));
    let problem = app.until("a reason", |screen| {
        let mut rows = screen.talks[&talk.session].rows.iter();
        rows.find_map(|row| match &row.content {
            Content::Choice { problem, .. } => problem.clone(),
            _ => None,
        })
    });
    assert!(
        problem.ends_with(" isn't there at the moment."),
        "{problem}"
    );
    line.set(Weather::Fine);
    app.until_there();
    assert!(!server.project().join("a.txt").exists());
    // It says something new, so the user has to read it again.
    let screen = app.screen.talks.get_mut(&talk.session).unwrap();
    screen.ready.clear();
    let read = app.read_question(&talk);
    app.order(answer(read));
    wait_until("the file", || server.project().join("a.txt").exists());
}

/// The phone is in a pocket, and the agents work. It only wakes up when somebody is needed, and
/// whoever takes it out then sees everything at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_in_a_pocket_rings_when_somebody_is_needed() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let (talk, other) = (
        there.new_session(&server).await,
        there.new_session(&server).await,
    );
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.put_into_the_pocket();
    let before = line.passed();
    let run = call("run", json!({ "id": "a", "lines": 100, "ms": 200 }));
    let write = Step {
        say: "Words. ".repeat(500),
        ..call("write", json!({ "path": "a.txt", "content": "x" }))
    };
    let text = prompt("Write it", &[run, write, say("**Finished**.")]);
    there.prompt(&talk, "p", &text).await.unwrap();
    let notice = app.until("a notification", |screen| screen.notices.first().cloned());
    assert_eq!(
        (notice.kind, &*notice.title, &*notice.text, notice.rings),
        (
            NoticeKind::Asks,
            "Write it",
            "Needs your answer: Write a.txt",
            true
        )
    );
    let passed = line.passed() - before;
    assert!(passed < 2_000, "{passed} bytes for one question");
    // The host has just started a session there, too. Nobody needs to hear of that.
    there.ask(&other, &prompt("Hello", &[say("Hi.")])).await;
    app.until("the next one", |screen| screen.notices.get(1).cloned());

    let question = there.question(&talk).await;
    there.answer(&talk, &question, true, None).await.unwrap();
    app.until("the end", |screen| {
        let mut notices = screen.notices.iter();
        notices.find(|it| it.kind == NoticeKind::Done && it.text == "Finished.")?;
        (!screen.is_awake).then_some(())
    });
    let title = |kind, title: &str| (kind, title.to_owned());
    let rings = [
        title(NoticeKind::Asks, "Write it"),
        title(NoticeKind::Done, "Hello"),
        title(NoticeKind::Done, "Write it"),
    ];
    assert_eq!(app.screen.rings, rings);

    // Whoever looks at it doesn't need the notification any more.
    let start = Instant::now();
    app.order(Order::Look { is_visible: true });
    app.wait_for_words(&talk, "Finished.");
    let time = start.elapsed();
    assert!(time < Duration::from_secs(2), "{time:?}");
    app.until("only the other one", |screen| {
        let [notice] = &screen.notices[..] else {
            return None;
        };
        (notice.title == "Hello").then_some(())
    });
    assert_eq!(app.screen.rings, rings);
}

/// Android ends the app now and then, and starts it again to have a look. The host says everything
/// again then.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_rings_twice() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let mut app = App::paired(&server, &line, Rights::ViewOnly).await;
    let old = there.new_session(&server).await;
    there.ask(&old, &prompt("Old", &[say("Hi.")])).await;
    // The user sees it in the list.
    app.wait_until_heard(|text| text.contains(&old.session));
    app.put_into_the_pocket();
    for name in ["One", "Two"] {
        let talk = there.new_session(&server).await;
        there.ask(&talk, &prompt(name, &[say("Done.")])).await;
        app.until(name, |screen| {
            let mut notices = screen.notices.iter();
            notices.find(|it| it.title == name).map(drop)
        });
    }
    let notices = app.screen.notices.iter();
    let [one, two] = &notices.map(|it| it.session.clone()).collect::<Vec<_>>()[..] else {
        panic!("{:?}", app.screen.notices);
    };
    app.order(Order::PutAway {
        session: one.clone(),
    });
    app.wait_until_heard(|text| {
        text.contains(&two.session) && text.matches(r#""isShown":true"#).count() == 1
    });

    app.restart_in_the_pocket();
    app.order(Order::Listen { always: true });
    app.order(Order::Check);
    app.until("the end of the check", |screen| {
        (screen.checks == 1).then_some(())
    });
    assert!(!app.screen.is_awake);
    let host = &app.screen.hosts[0];
    assert!(host.connection != Connection::There && host.alerts == Alerts::On);
    let titles = |screen: &Screen| -> Vec<String> {
        let notices = screen.notices.iter();
        notices.map(|notice| notice.title.clone()).collect()
    };
    assert_eq!(titles(&app.screen), ["Two"]);
    assert_eq!(app.screen.rings, []);
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Three", &[say("Done.")])).await;
    app.until("the next one", |screen| screen.rings.first().map(drop));
    assert_eq!(titles(&app.screen), ["Two", "Three"]);
}

/// Somebody allows something and puts the phone away at once. In a dead spot, they send a prompt, too.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_wants_gets_there_from_the_pocket() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.order(Order::Listen { always: true });
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(&talk, &prompt("Write it", &[write]), When::Now);
    let (question, ticket) = app.read_question(&talk);
    let session = app.key(&talk);
    app.order(Order::Answer {
        session: session.clone(),
        question,
        ticket,
        allow: true,
    });
    app.order(Order::Look { is_visible: false });
    wait_until("the file", || server.project().join("a.txt").exists());

    app.order(Order::Look { is_visible: true });
    app.until_there();
    line.set(Weather::Gone);
    line.forget();
    app.send(&talk, &prompt("Later", &[say("It's later.")]), When::Later);
    app.wait_until_saved(|text| text.contains("It's later."));
    app.order(Order::Look { is_visible: false });
    app.until("sleep", |screen| (!screen.is_awake).then_some(()));
    line.set(Weather::Fine);
    app.order(Order::Check);
    there
        .until("the prompt", |it| {
            (it.chat(&talk).turns.len() == 2).then_some(())
        })
        .await;
    app.until("the end of the check", |screen| {
        (screen.checks == 1 && !screen.is_awake).then_some(())
    });
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Without a background connection, the phone only says something while the app is open.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_wants_no_connection_in_the_background_has_none() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let (talk, other) = (
        there.new_session(&server).await,
        there.new_session(&server).await,
    );
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.order(Order::Look { is_visible: false });
    app.until("sleep", |screen| {
        let host = screen.hosts.first()?;
        let is_silent = host.connection != Connection::There && host.alerts == Alerts::Off;
        (is_silent && !screen.is_awake).then_some(())
    });
    let before = line.passed();
    there.ask(&talk, &prompt("Missed", &[say("One.")])).await;
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(line.passed(), before);

    // It's in the list, so nobody has to hear of it.
    app.order(Order::Look { is_visible: true });
    app.wait_for_words(&talk, "One.");
    there.ask(&other, &prompt("Heard", &[say("Two.")])).await;
    app.until("another one", |screen| screen.rings.first().map(drop));
    assert_eq!(app.screen.rings, [(NoticeKind::Done, "Heard".to_owned())]);
    app.order(Order::Close {
        session: app.key(&talk),
    });
    app.until("nothing new", |screen| {
        screen.notices.is_empty().then_some(())
    });
}
#[tokio::test(flavor = "multi_thread")]
async fn whatever_was_written_is_there_after_a_restart() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.order(Order::Write {
        session: app.key(&talk),
        text: "Half a thou".into(),
    });
    app.wait_until_saved(|text| text.contains("Half a thou"));
    app.restart();
    // The device isn't there yet, and the list is.
    app.until("the list", |screen| {
        (!screen.list.sessions.is_empty() && !screen.hosts.is_empty()).then_some(())
    });
    app.open(&talk);
    assert_eq!(app.screen.talks[&talk.session].draft, "Half a thou");
}

/// Made-up pictures. The host only looks at their first bytes.
fn picture(number: u8) -> Vec<u8> {
    let mut picture = b"\x89PNG\r\n\x1A\n".to_vec();
    picture.resize(50_000, number);
    picture
}

/// The names of all images in the rows, and what they're called on the way to Kotlin.
fn images(screen: &Screen, talk: &Talk) -> Vec<(String, String)> {
    let rows = screen.talks[&talk.session].rows.iter();
    let images = rows.flat_map(|row| match &row.content {
        Content::Prompt { images, .. } | Content::Images { images, .. } => images.clone(),
        _ => Vec::new(),
    });
    images.map(|image| (image.name, image.id)).collect()
}

/// Somebody takes pictures where there's no network, and Android ends the app in the meantime.
#[tokio::test(flavor = "multi_thread")]
async fn pictures_arrive_with_their_prompt() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    for number in [1, 2, 3] {
        app.attach(&talk, &format!("{number}.png"), &picture(number));
    }
    // The same one again changes nothing.
    app.attach(&talk, "3.png", &picture(3));
    let attached = |screen: &Screen| -> Vec<Attached> {
        let attached = &screen.talks[&talk.session].attached;
        attached.clone()
    };
    let second = attached(&app.screen)[1].clone();
    app.order(Order::Detach {
        session: app.key(&talk),
        image: second.id,
    });
    app.until("two of them", |screen| {
        (attached(screen).len() == 2).then_some(())
    });
    app.wait_until_saved(|text| text.contains("3.png") && !text.contains("2.png"));
    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    app.until("the pictures", |screen| {
        (attached(screen).len() == 2).then_some(())
    });
    let last = &attached(&app.screen)[1];
    assert_eq!(fs::read(&last.file).unwrap(), picture(3));

    app.send(&talk, &prompt("Look", &[say("I see.")]), When::Now);
    app.until("an empty field", |screen| {
        attached(screen).is_empty().then_some(())
    });
    app.wait_until_saved(|text| text.contains("I see."));
    app.restart();
    line.set(Weather::Fine);
    app.until_there();
    app.open(&talk);
    app.wait_for_words(&talk, "I see.");
    assert_eq!(server.requests().len(), 1);
    let shown = images(&app.screen, &talk);
    let names: Vec<_> = shown.iter().map(|(name, _)| &**name).collect();
    assert_eq!(names, ["1.png", "3.png"]);

    // The phone had them already. And when Android has deleted them, the host still has them.
    let before = line.passed();
    assert_eq!(
        app.image(&talk, &shown[0].1, Some(256)).unwrap(),
        picture(1)
    );
    assert!(line.passed() - before < 20_000);
    fs::remove_dir_all(app.folder.path().join(PICTURES)).unwrap();
    for (number, (_, image)) in [1, 3].into_iter().zip(&shown) {
        assert_eq!(app.image(&talk, image, None).unwrap(), picture(number));
    }
    assert_eq!(app.screen.problems, [""; 0]);
}

/// What the agent has looked at can be seen, too. A small picture only costs as much as a small one,
/// and all of it comes when somebody looks closer.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_sees_what_the_agent_has_seen() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut content = std::io::Cursor::new(Vec::new());
    let blue = image::RgbImage::from_fn(900, 600, |x, y| {
        // With so much noise, a PNG is large.
        let noise = (x + 1_000 * y).wrapping_mul(2_654_435_761) >> 26;
        image::Rgb([20, noise as u8, 200])
    });
    blue.write_to(&mut content, image::ImageFormat::Png)
        .unwrap();
    let content = content.into_inner();
    assert!(content.len() > 300_000, "{}", content.len());
    fs::write(server.project().join("blue.png"), &content).unwrap();
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let read = call("read", json!({ "path": "blue.png" }));
    app.send(&talk, &prompt("Look", &[read, say("Blue.")]), When::Now);
    app.wait_for_words(&talk, "Blue.");
    let shown = images(&app.screen, &talk);
    let [(_, image)] = &shown[..] else {
        panic!("{:?}", app.rows(&talk));
    };
    let before = line.passed();
    for _ in 0..2 {
        let small = app.image(&talk, image, Some(256)).unwrap();
        let small = image::load_from_memory(&small).unwrap();
        assert_eq!((small.width(), small.height()), (256, 171));
    }
    let passed = line.passed() - before;
    assert!(passed < 100_000, "{passed} bytes for a small picture");
    assert_eq!(app.image(&talk, image, None).unwrap(), content);
    // It's there already, and Kotlin makes it as small as it wants.
    let before = line.passed();
    assert_eq!(app.image(&talk, image, Some(512)).unwrap(), content);
    assert!(line.passed() - before < 20_000);

    fs::remove_dir_all(app.folder.path().join(PICTURES)).unwrap();
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.screen.pictures.clear();
    app.order(Order::LoadImage {
        session: app.key(&talk),
        image: image.clone(),
        most: Some(512),
    });
    line.set(Weather::Fine);
    let picture = app.until("the image", |screen| {
        let wish = (image.clone(), Some(512));
        screen.pictures.get(&wish).cloned()
    });
    assert!(matches!(picture, Picture::There { .. }), "{picture:?}");
}

/// Somebody writes in the underground, and Android ends the app before there's a network again.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_without_a_connection_arrives_once() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.send(&talk, &prompt("One", &[say("First.")]), When::Later);
    app.send(&talk, &prompt("Two", &[say("Second.")]), When::Later);
    app.send(&talk, "Never mind", When::Later);
    let waiting = |screen: &Screen| -> Vec<String> {
        let waiting = screen.talks[&talk.session].about.waiting.iter();
        waiting.map(|it| it.line.clone()).collect()
    };
    let all = app.until("the prompts", |screen| {
        let talk = &screen.talks[&talk.session].about;
        (talk.waiting.len() == 3).then(|| talk.waiting.clone())
    });
    assert!(all.iter().all(|prompt| !prompt.is_there));
    app.order(Order::TakeBack {
        session: app.key(&talk),
        prompt: all[2].id.clone(),
    });
    app.until("one less", |screen| {
        (waiting(screen).len() == 2).then_some(())
    });
    app.wait_until_saved(|text| text.contains("Second.") && !text.contains("Never mind"));

    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.order(Order::Open {
        session: app.key(&talk),
        folder: None,
    });
    app.until("the prompts after a restart", |screen| {
        let talk = screen.talks.get(&talk.session)?;
        (talk.about.waiting.len() == 2).then_some(())
    });
    line.set(Weather::Fine);
    app.wait_for_words(&talk, "Second.");
    app.until("nothing that waits", |screen| {
        waiting(screen).is_empty().then_some(())
    });
    there
        .until("both turns", |it| {
            (it.chat(&talk).turns.len() == 2).then_some(())
        })
        .await;
    assert_eq!(
        server.requests().len(),
        2,
        "the agent has heard each of them once"
    );
    assert!(app.screen.problems.is_empty());
}

/// The user looks for a folder, starts a session in it, and chooses another model.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_start_on_the_phone() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let host = app.screen.hosts[0].id.clone();
    let project = server.project();
    let above = project.parent().unwrap().to_string_lossy().into_owned();
    app.order(Order::LookInto {
        host: host.clone(),
        folder: Some(above),
    });
    let folder = app.until("the folder", |screen| {
        let Some(Folders::Inside { folders, .. }) = &screen.folders else {
            return None;
        };
        let name = project.file_name()?.to_string_lossy();
        folders.iter().find(|it| it.name == name).cloned()
    });
    app.order(Order::WorkIn {
        host: host.clone(),
        folder: folder.path,
        session: None,
    });
    let (session, folder) = app.until("a new session", |screen| screen.begun.clone());
    let talk = Talk::named(session.session.rsplit('/').next().unwrap());
    app.order(Order::Open {
        session: session.clone(),
        folder: Some(folder),
    });
    app.until("the question whether it's trusted", |screen| {
        let about = &screen.talks.get(&talk.session)?.about;
        let [note] = &about.notes[..] else {
            return None;
        };
        (about.is_new && note.is_obstacle && note.way == Way::Trust).then_some(())
    });
    app.order(Order::Trust {
        session: session.clone(),
        is_trusted: true,
    });
    let model = app.until("the models", |screen| {
        let mut models = screen.models.iter();
        models.find(|model| model.id == "scripted-small").cloned()
    });
    app.order(Order::UseModel {
        session: session.clone(),
        choice: Choice {
            model: model.id,
            level: None,
            context: None,
        },
    });
    app.until("no more questions", |screen| {
        let about = &screen.talks[&talk.session].about;
        let choice = about.choice.as_ref()?;
        (about.notes.is_empty() && choice.model == "scripted-small").then_some(())
    });
    // The folder is trusted, so nobody has to allow this.
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(
        &talk,
        &prompt("Write it", &[write, say("It's done.")]),
        When::Now,
    );
    app.wait_for_words(&talk, "It's done.");
    assert!(project.join("a.txt").exists());
    app.until("an ordinary session", |screen| {
        let about = &screen.talks[&talk.session].about;
        let [session] = &screen.list.sessions[..] else {
            return None;
        };
        let is_known = session.title == "Write it" && session.section != Section::Unsent;
        (!about.is_new && is_known).then_some(())
    });
    assert_eq!(server.requests()[0].model, "scripted-small");
    app.order(Order::UseModel {
        session,
        choice: Choice {
            model: "scripted-large".into(),
            level: Some("high".into()),
            context: None,
        },
    });
    app.until("the other model", |screen| {
        let choice = screen.talks[&talk.session].about.choice.as_ref()?;
        let is_it = choice.model == "scripted-large" && choice.level.as_deref() == Some("high");
        is_it.then_some(())
    });
    there.open(&talk, None).await;
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Somebody has an idea in the underground. Android ends the app twice before they're outside again.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_without_a_connection_starts_once() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let known = there.new_session(&server).await;
    there.ask(&known, &prompt("Known", &[say("One.")])).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let host = app.screen.hosts[0].id.clone();
    app.until("the list", |screen| screen.list.sessions.first().map(drop));
    // It's saved a bit later, for the next time without a connection.
    app.wait_for_file("app/devices", |text| text.contains("Known"));
    line.set(Weather::Gone);
    line.forget();
    app.until("the outage", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.order(Order::LookInto {
        host: host.clone(),
        folder: None,
    });
    let folder = app.until("the folders from before", |screen| {
        match screen.folders.as_ref()? {
            Folders::Recent { folders } => folders.first().cloned(),
            Folders::Inside { .. } => None,
        }
    });
    app.order(Order::WorkIn {
        host,
        folder: folder.path,
        session: None,
    });
    let (session, folder) = app.until("a new session", |screen| screen.begun.clone());
    let talk = Talk::named(session.session.rsplit('/').next().unwrap());
    let open = Order::Open {
        session: session.clone(),
        folder: Some(folder),
    };
    app.order(open.clone());
    app.order(Order::Write {
        session: session.clone(),
        text: "An idea".into(),
    });
    let state = |screen: &Screen| {
        let first = screen.list.sessions.first()?;
        Some((first.section, first.state, first.title.clone()))
    };
    app.until("the draft in the list", |screen| {
        (state(screen)? == (Section::Unsent, State::Draft, "An idea".into())).then_some(())
    });
    app.wait_until_saved(|text| text.contains("An idea"));

    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.order(open.clone());
    app.until("the draft", |screen| {
        (screen.talks.get(&talk.session)?.draft == "An idea").then_some(())
    });
    let text = prompt("A better idea", &[say("Two.")]);
    app.send(&talk, &text, When::Now);
    app.until("that it waits", |screen| {
        let (section, state, title) = state(screen)?;
        let is_it = (section, state) == (Section::Unsent, State::Waits);
        (is_it && title.contains("A better idea")).then_some(())
    });
    app.wait_until_saved(|text| text.contains("A better idea"));

    app.restart();
    app.until("the device again", |screen| screen.hosts.first().map(drop));
    app.order(open);
    line.set(Weather::Fine);
    app.wait_for_words(&talk, "Two.");
    app.until("an ordinary session", |screen| {
        let all = &screen.list.sessions;
        let is_known = all.iter().all(|it| it.section != Section::Unsent);
        (all.len() == 2 && is_known).then_some(())
    });
    assert_eq!(there.list().await.len(), 2);
    assert_eq!(server.requests().len(), 2, "each prompt was sent once");
}

/// The disk is full, for example. Android can end the app at any time, and then all of it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_hears_if_nothing_can_be_saved() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let write = |text: &str| Order::Write {
        session: SessionKey::new(&app.screen.hosts[0].id, &talk.session),
        text: text.into(),
    };
    let (first, second) = (write("One"), write("One, two"));
    app.order(first);
    app.wait_until_saved(|text| text.contains("One"));
    assert_eq!(app.screen.not_saved, None);
    // Something is in the way.
    let drafts = app.folder.path().join("app/drafts");
    fs::remove_dir_all(&drafts).unwrap();
    fs::write(&drafts, "").unwrap();
    app.order(second);
    app.until("a warning", |screen| screen.not_saved.clone());
    fs::remove_file(&drafts).unwrap();
    app.until("that it's over", |screen| {
        screen.not_saved.is_none().then_some(())
    });
    app.wait_until_saved(|text| text.contains("One, two"));
}

/// The user thinks better of it before anybody else knows about the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_can_be_thrown_away() {
    let (server, line) = server().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    line.set(Weather::Gone);
    line.forget();
    app.until("the outage", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.order(Order::WorkIn {
        host: app.screen.hosts[0].id.clone(),
        folder: server.project().to_str().unwrap().into(),
        session: None,
    });
    let (session, folder) = app.until("a new session", |screen| screen.begun.clone());
    app.order(Order::Open {
        session: session.clone(),
        folder: Some(folder),
    });
    app.order(Order::Send {
        session: session.clone(),
        text: "A bad idea".into(),
        when: When::Now,
    });
    app.until("that it waits", |screen| {
        (screen.list.sessions.first()?.state == State::Waits).then_some(())
    });
    app.wait_until_saved(|text| text.contains("A bad idea"));
    app.order(Order::Delete { session });
    app.until("an empty list", |screen| {
        screen.list.sessions.is_empty().then_some(())
    });
    let drafts = app.folder.path().join("app/drafts");
    wait_until("that it isn't on the disk any more", || {
        fs::read_dir(&drafts).unwrap().count() == 0
    });
    line.set(Weather::Fine);
    app.until_there();
    // If it was still on its way somewhere, it would arrive now.
    app.order(Order::NetworkChanged);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(server.client().await.list().await.len(), 0);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Everything that helps to keep the list short.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_can_be_tidied_up_from_the_phone() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let session = app.key(&talk);
    let first = |app: &mut App, what: &str, is_it: &dyn Fn(&message::Session) -> bool| {
        app.until(what, |screen| {
            is_it(screen.list.sessions.first()?).then_some(())
        });
    };
    first(&mut app, "a new one", &|it| it.section == Section::New);
    app.order(Order::Retitle {
        session: session.clone(),
        title: " Greetings ".into(),
    });
    first(&mut app, "its title", &|it| it.title == "Greetings");

    app.open(&talk);
    first(&mut app, "that it's read", &|it| it.is_read);
    // It's still open, but whoever wants it to be new knows what's in it.
    app.order(Order::MarkRead {
        session: session.clone(),
        is_read: false,
    });
    first(&mut app, "that it's new", &|it| it.section == Section::New);
    app.order(Order::Retitle {
        session: session.clone(),
        title: "Greetings again".into(),
    });
    first(&mut app, "another title", &|it| it.title.contains("again"));
    assert!(!app.screen.list.sessions[0].is_read, "it stays new");

    let archive = |is_archived| Order::Archive {
        session: session.clone(),
        is_archived,
    };
    let search = |words: &str| Order::List {
        search: words.into(),
        most: 50,
    };
    app.order(archive(true));
    app.until("an empty list", |screen| {
        screen.list.sessions.is_empty().then_some(())
    });
    app.order(search("greet"));
    first(&mut app, "the archived one", &|it| it.is_archived);
    app.order(archive(false));
    app.order(search(""));
    first(&mut app, "that it's back", &|it| !it.is_archived);

    app.order(Order::Write {
        session: session.clone(),
        text: "Not finished".into(),
    });
    app.wait_until_saved(|text| text.contains("Not finished"));
    app.order(Order::Delete { session });
    app.until("that it's gone", |screen| {
        screen.list.sessions.is_empty().then_some(())
    });
    assert_eq!(there.list().await.len(), 0);
    let drafts = app.folder.path().join("app/drafts");
    assert_eq!(fs::read_dir(drafts).unwrap().count(), 0);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Nobody tells a phone that its old way to the host is gone. Without the hint, it would only notice
/// that after 20 seconds of silence.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_there_again_right_after_the_network_has_changed() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    line.forget();
    app.order(Order::NetworkChanged);
    let start = Instant::now();
    let talk = there.new_session(&server).await;
    there.ask(&talk, "Hello").await;
    app.until("the new session", |screen| {
        screen.list.sessions.first().map(drop)
    });
    let time = start.elapsed();
    assert!(time < Duration::from_secs(5), "{time:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_nobody_wants_comes_back() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::ViewOnly).await;
    app.open(&talk);
    app.send(&talk, "Do it", When::Now);
    let text = app.until("the prompt", |screen| {
        let draft = &screen.talks[&talk.session].draft;
        (!draft.is_empty()).then(|| draft.clone())
    });
    assert_eq!(text, "Do it");
    app.until("a reason", |screen| screen.problems.first().map(drop));
    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    // If the app hasn't saved it by then, the host has to refuse it once more.
    app.until("the prompt again", |screen| {
        (screen.talks[&talk.session].draft == "Do it").then_some(())
    });
}
