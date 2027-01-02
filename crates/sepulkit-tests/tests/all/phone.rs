//! The Android app without its screen. The test plays the part of Kotlin: it knows nothing but what
//! comes over the border as JSON, and does what a user would do with it.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};
use sepulkit_desktop::{key::SessionKey, several::Fate, work::When};
use sepulkit_link::{
    devices::{DEVICES, PAIR, PairingCode, Rights, StartPairing},
    extension::HOST,
    remote::{address::Address, invitation::Invitation},
};
use sepulkit_mobile::{
    message::{
        self, Alerts, AllowsAll, Answer, Attached, Before, Choice, Connection, Did, Folders,
        InBackground, List, Model, Notice, NoticeKind, Order, Pairing, PanelKey, PanelName,
        Picture, Piece, Ready, Scope, Section, Seen, Show, State, Way,
    },
    parts::Node,
    phone::{Phone, Start},
    rows::{Content, Row, looks},
};
use sepulkit_tests::{
    REAL_TOOLS,
    script::{self, Step, call, prompt, say},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

use crate::{
    allow_all::{allow, as_agent, risky},
    copilot::Copilot,
    extensions::{ext, publish, start_on},
    imports::{ONLY_WHEN_OPENED, ask_an_agent, new_log, talk_of},
    pair::{self, Line, Weather},
    remote::{self, fine},
    rig::{Follower, PATIENCE, Rig, Talk, text, wait_until},
    sessions::trust,
};

/// What Kotlin knows, and what it would draw.
#[derive(Default)]
struct Screen {
    hosts: Vec<message::Host>,
    /// How often everything about a computer had to go.
    forgotten: usize,
    pairing: Option<Pairing>,
    list: List,
    /// What the user should know before something happens to several sessions.
    before: Option<Before>,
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
    panels: Vec<PanelName>,
    commands: Vec<message::CommandName>,
    /// What commands have answered.
    said: Vec<String>,
    /// What's in the clipboard.
    copied: Option<String>,
    /// What one of them wants to know first, and its number.
    asked: Option<(u64, String)>,
    /// The one that's open.
    panel: message::Panel,
    suggested: Option<(PanelKey, String)>,
}

#[derive(Default)]
struct Conversation {
    about: message::Talk,
    rows: Vec<Row>,
    ready: HashMap<u32, Ready>,
    draft: String,
    /// The pictures and files that belong to it, and the file that became one the last time.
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
            // All screens about it close.
            Show::Forgotten { .. } => {
                self.forgotten += 1;
                self.talks.clear();
                self.panel = message::Panel::default();
            }
            Show::Pairing { state } => self.pairing = Some(state),
            Show::List { list } => self.list = list,
            Show::Before { before } => self.before = Some(before),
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
                ..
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
            Show::Attached { session, all, done } => {
                let talk = self.talks.entry(name(&session)).or_default();
                talk.attached = all;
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
            Show::Copied { text } => self.copied = Some(text),
            Show::Problem { text } => self.problems.push(text),
            Show::NotSaved { problem } => self.not_saved = problem,
            Show::Extensions {
                panels, commands, ..
            } => (self.panels, self.commands) = (panels, commands),
            Show::Said { text, .. } => self.said.push(text),
            Show::Asks {
                number, question, ..
            } => self.asked = Some((number, question)),
            Show::Panel { state, .. } => self.panel = *state,
            Show::Suggested { panel, title } => self.suggested = Some((panel, title)),
            Show::Crashed => panic!("the core has crashed"),
        }
    }
}

struct App {
    phone: Option<Phone>,
    shows: Receiver<String>,
    screen: Screen,
    /// The screen shows the list, and not a conversation or something else.
    is_at_list: bool,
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
            is_at_list: true,
            folder,
        };
        app.look(true);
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
        self.look(true);
    }

    /// Android ends the app and starts it again, and nobody looks. Only what's on the disk at that
    /// moment is still there, whatever the old one does while it ends.
    fn restart_in_the_pocket(&mut self) {
        let now = self.saved();
        self.restart_with(now);
    }

    /// What's on the disk at this moment.
    fn saved(&self) -> TempDir {
        let folder = tempfile::tempdir().unwrap();
        copy(self.folder.path(), folder.path());
        folder
    }

    /// Android ends the app, and this is all that it has written until then.
    fn restart_with(&mut self, folder: TempDir) {
        self.end();
        let (phone, shows) = start(folder.path().to_owned());
        (self.phone, self.shows, self.screen) = (Some(phone), shows, Screen::default());
        (self.folder, self.is_at_list) = (folder, true);
    }

    /// The user installs this version, and until now, they had the one that has left `before` on
    /// their phone. It knew the same computer, where `project` is.
    fn update(&mut self, before: &Path, project: &Path) {
        const HOST: &str = "pprhbpq09ze7nqw8rnn4gtnj3m";
        let host = self.screen.hosts[0].id.name().to_owned();
        let project = json!(project).to_string();
        self.end();
        let folder = self.folder.path();
        // The old one may still be writing something for a moment.
        wait_until("the end of the files", || {
            fs::remove_dir_all(folder.join("app")).is_ok()
        });
        copy_with(&before.join("app"), &folder.join("app"), &|text| {
            text.replace(HOST, &host)
                .replace(r"C:\\Users\\ada\\website", project.trim_matches('"'))
        });
        let read = |folder: &Path| -> Value {
            let text = fs::read(folder.join("remote-hosts.json")).unwrap();
            serde_json::from_slice(&text).unwrap()
        };
        let (now, mut known) = (read(folder), read(before));
        // It was in use until a moment ago, whenever that version was.
        for name in ["key", "addresses", "last_seen"] {
            known[0][name] = now[0][name].clone();
        }
        fs::write(folder.join("remote-hosts.json"), known.to_string()).unwrap();
        self.restart();
    }

    /// The app isn't running, and the phone hasn't reached the computer for so many days.
    fn let_days_pass(&mut self, days: u64) {
        self.end();
        let file = self.folder.path().join("remote-hosts.json");
        let mut known: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let seen = now.as_secs() - days * 24 * 60 * 60;
        known[0]["last_seen"]["secs_since_epoch"] = seen.into();
        fs::write(&file, known.to_string()).unwrap();
    }

    /// All files on the phone that are from computers, and not from the user.
    fn what_is_kept(&self) -> Vec<PathBuf> {
        let folders = ["app/talks", "app/devices", "app/heard", PICTURES].into_iter();
        let folders = folders.map(|name| self.folder.path().join(name));
        let files = folders.filter_map(|folder| fs::read_dir(folder).ok());
        files.flatten().flatten().map(|file| file.path()).collect()
    }

    fn until_nothing_is_kept(&self) {
        let start = Instant::now();
        loop {
            let files = self.what_is_kept();
            if files.is_empty() {
                return;
            }
            assert!(start.elapsed() < PATIENCE, "it still has {files:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Somebody opens the app or leaves it. Android says both in this order.
    fn look(&self, is_visible: bool) {
        let is_in_front = is_visible;
        let mut orders = [Order::Look { is_visible }, Order::Front { is_in_front }];
        if !is_visible {
            orders.reverse();
        }
        orders.into_iter().for_each(|order| self.order(order));
    }

    /// This conversation is on the screen now, or something else that isn't the list.
    fn at(&mut self, talk: Option<&Talk>) {
        self.is_at_list = false;
        self.order(Order::At {
            rows: Vec::new(),
            session: talk.map(|talk| self.key(talk)),
        });
    }

    /// The list is on the screen, and says who needs the user.
    fn at_list(&mut self) {
        self.is_at_list = true;
        let rows = self.screen.list.sessions.iter();
        let rows = rows.filter(|row| matches!(row.state, State::Asks | State::Failed | State::New));
        self.order(Order::At {
            rows: rows.map(|row| row.key.clone()).collect(),
            session: None,
        });
    }

    /// Back to the list.
    fn close(&mut self, talk: &Talk) {
        self.at_list();
        self.order(Order::Close {
            session: self.key(talk),
        });
    }

    /// The user puts the phone away, and it falls asleep.
    fn put_into_the_pocket(&mut self) {
        self.order(Order::Listen { always: true });
        self.look(false);
        self.until("sleep", |screen| {
            let host = screen.hosts.first()?;
            let is_silent = host.connection != Connection::There && !screen.is_awake;
            (is_silent && host.alerts == Alerts::On).then_some(())
        });
    }

    /// Nothing happens, so there's nothing to do.
    fn until_it_rests(&self, when: &str) {
        let phone = self.phone.as_ref().unwrap();
        wait_until(when, || {
            let before = phone.turns();
            std::thread::sleep(Duration::from_millis(400));
            phone.turns() - before < 5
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

    /// The same for the state of the app.
    fn wait_until_state(&self, is_it: impl Fn(&str) -> bool) {
        self.wait_for_file("app", is_it);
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
                Ok(json) => {
                    let show = serde_json::from_str(&json).unwrap();
                    let is_list = matches!(show, Show::List { .. });
                    self.screen.take(show);
                    if is_list && self.is_at_list {
                        self.at_list();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    let panel: Vec<_> = nodes(&self.screen.panel).map(words_of).collect();
                    panic!("waited too long for {what}. The panel says {panel:?}")
                }
                Err(RecvTimeoutError::Disconnected) => panic!("it has ended before {what}"),
            }
        }
    }

    fn key(&self, talk: &Talk) -> SessionKey {
        SessionKey::new(&self.screen.hosts[0].id, &talk.session)
    }

    fn open(&mut self, talk: &Talk) {
        self.at(Some(talk));
        self.order(Order::Open {
            session: self.key(talk),
            folder: None,
            chat: None,
        });
        self.until("the conversation", |screen| {
            let talk = screen.talks.get(&talk.session)?;
            (!talk.rows.is_empty() || !talk.about.is_coming).then_some(())
        });
    }

    fn send(&self, talk: &Talk, text: &str, when: impl Into<Option<When>>) {
        self.order(Order::Send {
            session: self.key(talk),
            text: text.into(),
            when: when.into(),
        });
    }

    /// The user adds a picture or another file to what they're writing.
    fn attach(&mut self, talk: &Talk, name: &str, content: &[u8]) {
        let file = self.folder.path().join(Uuid::now_v7().to_string());
        fs::write(&file, content).unwrap();
        let session = self.key(talk);
        self.order(match name.ends_with(".png") {
            true => Order::Attach {
                session,
                file: file.clone(),
                name: Some(name.into()),
                media_type: "image/png".into(),
                width: 3,
                height: 2,
            },
            false => Order::AttachFile {
                session,
                file: file.clone(),
                name: name.into(),
            },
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

    /// Waits for something that the user can open, with a title and a note that begin like this.
    fn until_line(&mut self, talk: &Talk, start: &str) -> u32 {
        self.until(start, |screen| {
            let mut rows = screen.talks.get(&talk.session)?.rows.iter();
            let is_it = |row: &&Row| {
                matches!(row.content, Content::Line { .. })
                    && words(&row.content).starts_with(start)
            };
            Some(rows.find(is_it)?.id)
        })
    }

    /// The user taps on this.
    fn toggle(&self, talk: &Talk, row: u32) {
        let session = self.key(talk);
        self.order(Order::Toggle { session, row });
    }

    /// The user opens the panel of an extension that they see beside a conversation.
    fn open_panel(&mut self, talk: &Talk, name: &str) -> PanelKey {
        let (extension, panel) = self.until("the panel", |screen| {
            let mut panels = screen.panels.iter();
            let panel = panels.find(|it| it.title == name)?;
            Some((panel.extension.clone(), panel.panel.clone()))
        });
        let panel = PanelKey {
            session: self.key(talk),
            extension,
            panel,
        };
        self.order(Order::OpenPanel {
            panel: panel.clone(),
        });
        panel
    }

    fn does(&self, panel: &PanelKey, what: Did) {
        self.order(Order::InPanel {
            panel: panel.clone(),
            what,
        });
    }

    fn wait_for_panel(&mut self, what: &str, is_it: impl Fn(&message::Panel) -> bool) {
        self.until(what, |screen| is_it(&screen.panel).then_some(()));
    }

    fn wait_for_panel_words(&mut self, wanted: &str) {
        self.wait_for_panel(wanted, |panel| {
            nodes(panel).any(|node| words_of(node).contains(wanted))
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

    /// What they say to a question that they've read.
    fn answer(&self, talk: &Talk, (question, ticket): (u32, u32), answer: Answer) {
        self.order(Order::Answer {
            session: self.key(talk),
            question,
            ticket,
            answer,
        });
    }

    /// A question says something new, so the user has to read it again.
    fn forget_what_was_read(&mut self, talk: &Talk) {
        let screen = self.screen.talks.get_mut(&talk.session).unwrap();
        screen.ready.clear();
    }

    /// Waits until the conversation says this about "Allow all".
    fn until_allows(&mut self, talk: &Talk, expected: AllowsAll) {
        let what = format!("{expected:?}");
        self.until(&what, |screen| {
            let about = &screen.talks.get(&talk.session)?.about;
            (about.allows_all == expected).then_some(())
        });
    }

    /// For what that counts.
    fn scope(&self, talk: &Talk) -> Scope {
        self.screen.talks[&talk.session].about.scope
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

/// The same, but something else is in the names and the texts.
fn copy_with(from: &Path, to: &Path, swap: &impl Fn(&str) -> String) {
    fs::create_dir(to).unwrap();
    for file in fs::read_dir(from).unwrap().flatten() {
        let name = swap(file.file_name().to_str().unwrap());
        let (from, to) = (file.path(), to.join(name));
        if from.is_dir() {
            copy_with(&from, &to, swap);
            continue;
        }
        match fs::read_to_string(&from) {
            Ok(text) => fs::write(to, swap(&text)).unwrap(),
            // It's a picture.
            Err(_) => drop(fs::copy(from, to).unwrap()),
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
        Content::View { root } => words_of(root),
        _ => String::new(),
    }
}

/// What an extension has drawn.
fn words_of(node: &Node) -> String {
    let all = |nodes: &[Node]| {
        let words = nodes.iter().map(words_of);
        words.collect::<Vec<_>>().join(" ")
    };
    match node {
        Node::Column { children, .. } | Node::Row { children, .. } => all(children),
        Node::Text { text, .. } | Node::Code { text } => text.text.clone(),
        Node::Block { block, .. } => words(block),
        Node::Button { label, .. } => format!("[{label}]"),
        Node::Entry { inside, .. } => words_of(inside),
        Node::Picture { image } => image.name.clone(),
        Node::Drawing { label, .. } => label.clone(),
        _ => String::new(),
    }
}

/// The node with this ID.
fn find<'a>(node: &'a Node, wanted: &str) -> Option<&'a Node> {
    match node {
        Node::Column { children, .. } | Node::Row { children, .. } => {
            children.iter().find_map(|child| find(child, wanted))
        }
        Node::Entry { inside, .. } => find(inside, wanted),
        Node::Button { id, .. }
        | Node::Checkbox { id, .. }
        | Node::Select { id, .. }
        | Node::Input { id, .. } => (id == wanted).then_some(node),
        Node::Board(board) => (board.id == wanted).then_some(node),
        _ => None,
    }
}

/// What's in a panel, without the rows that aren't there yet.
fn nodes(panel: &message::Panel) -> impl Iterator<Item = &Node> {
    let pieces = panel.rows.iter().flatten();
    let rows = pieces.flat_map(|piece| match piece {
        Piece::Rows { rows } => &rows[..],
        Piece::Missing { .. } => &[],
    });
    rows.filter_map(|row| match &row.content {
        Content::View { root } => Some(root),
        _ => None,
    })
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
    let read = app.read_question(&talk);
    app.answer(&talk, read, Answer::Allow);
    app.wait_for_words(&talk, "It's done.");
    let written = fs::read_to_string(server.project().join("a.txt"));
    assert_eq!(written.unwrap(), "from the phone");
    assert_eq!(app.screen.problems, [""; 0]);
}

/// What its agent has started is below a session, and goes the same way after one question.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_goes_with_what_its_agent_has_started() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let plan = there.new_session(&server).await;
    there.ask(&plan, &prompt("Plan it", &[say("Done.")])).await;
    let build = ["new", "--id", "build", &prompt("Build it", &[say("Done.")])];
    let started = as_agent(plan.name(), &mut server.sepulkit(&build));
    assert_eq!(started.code, 0, "{started:?}");
    let other = there.new_session(&server).await;
    there.ask(&other, &prompt("Other", &[say("Done.")])).await;

    let mut app = App::paired(&server, &line, Rights::Full).await;
    let until_listed = |app: &mut App, expected: &[(&str, usize)]| {
        app.until("these sessions", |screen| {
            let sessions = screen.list.sessions.iter();
            let below = |it: &message::Session| it.below.as_ref().map_or(0, |it| it.all.len());
            let listed: Vec<_> = sessions.map(|it| (&*it.title, below(it))).collect();
            (listed == expected).then_some(())
        });
    };
    let decide = |app: &mut App, fate: Fate, title: &str| {
        let sessions = vec![app.key(&plan)];
        app.order(Order::Ask { fate, sessions });
        let before = app.until("the question", |screen| {
            screen.before.clone().filter(|it| it.fate == fate)
        });
        let about: Vec<_> = before.all.iter().map(|it| (&*it.title, it.level)).collect();
        assert_eq!(about, [("Plan it", 0), ("Build it", 1)]);
        assert_eq!(before.title, title);
        let (fate, sessions) = (before.fate, before.sessions);
        app.order(Order::Decide { fate, sessions });
    };
    until_listed(&mut app, &[("Other", 0), ("Plan it", 1)]);
    let what = "“Plan it” and the session below it";
    let name = app.screen.hosts[0].name.clone();
    decide(
        &mut app,
        Fate::Archive,
        &format!("Archive {what} on {name}?"),
    );
    until_listed(&mut app, &[("Other", 0)]);
    let back = format!("Take back {what} on {name} from the archive?");
    decide(&mut app, Fate::TakeBack, &back);
    until_listed(&mut app, &[("Other", 0), ("Plan it", 1)]);
    decide(&mut app, Fate::Delete, &format!("Delete {what} on {name}?"));
    until_listed(&mut app, &[("Other", 0)]);
    let list = server
        .sepulkit(&["list", "--archived", "--json"])
        .output()
        .unwrap();
    let left: Vec<Value> = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(app.screen.problems, [""; 0]);
}

/// A phone can only select what's on its screen, and an answer can be longer than that.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_and_its_code_can_be_copied() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let answer = "Run **this**:\n\n```sh\ncargo test\n```\n\nThat's all.";
    let steps = [
        call("run", json!({ "id": "a", "lines": 3, "ms": 5 })),
        say(answer),
    ];
    app.send(&talk, &prompt("Work", &steps), When::Now);
    let find = |screen: &Screen, is_it: fn(&Content) -> bool| {
        let rows = &screen.talks.get(&talk.session)?.rows;
        Some(rows.iter().find(|row| is_it(&row.content))?.id)
    };
    let end = app.until("the end", |screen| {
        find(screen, |content| matches!(content, Content::Footer { .. }))
    });
    let is_code = |content: &Content| matches!(content, Content::Code { .. });
    let code = find(&app.screen, is_code).unwrap();
    for (row, expected) in [(code, "cargo test"), (end, answer)] {
        app.order(Order::Copy {
            session: app.key(&talk),
            row,
        });
        app.until(expected, |screen| {
            (screen.copied.as_deref() == Some(expected)).then_some(())
        });
    }
    assert_eq!(app.screen.problems, [""; 0]);
}

/// The list behind the last line of a turn only comes when somebody opens it, also if they may only watch.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_on_the_phone_ends_with_what_it_has_changed() {
    let (server, line) = pair::server().await;
    fs::write(server.project().join("main.rs"), "fn main() {}\n").unwrap();
    server.commit_project();
    server.start_host_with(&[(REAL_TOOLS, "1")]);
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    trust(&there, &server).await;
    let after = "fn main() {\n    new();\n}\n";
    let write = json!({ "path": "main.rs", "content": after });
    let check = json!({ "command": "rustfmt --check main.rs" });
    let steps = [call("write", write), call("shell", check), say("Done.")];

    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.send(&talk, &prompt("Write it", &steps), When::Now);
    let mut watching = App::paired(&server, &line, Rights::ViewOnly).await;
    watching.open(&talk);
    for app in [&mut app, &mut watching] {
        let changed = app.until_line(&talk, "1 file changed  +3 −1");
        app.toggle(&talk, changed);
        app.until_line(&talk, "rustfmt --check main.rs passed");
        let file = app.until_line(&talk, "main.rs +3 −1");
        app.toggle(&talk, file);
        app.until("the difference", |screen| {
            let rows = &screen.talks[&talk.session].rows;
            let is_it = |content: &Content| matches!(content, Content::Diff { text, .. } if text.text.contains("new();"));
            rows.iter().any(|row| is_it(&row.content)).then_some(())
        });
    }

    // One of them takes it back. Whoever watches sees that, too, without asking for anything.
    let undo = |screen: &Screen| {
        let rows = screen.talks[&talk.session].rows.iter();
        let mut undos = rows.filter_map(|row| match &row.content {
            Content::Undo {
                button,
                done,
                is_under_way: false,
                ..
            } => {
                let done = done.as_ref().map(|done| done.text.clone());
                Some((row.id, button.clone(), done.unwrap_or_default()))
            }
            _ => None,
        });
        undos.next()
    };
    assert_eq!(
        undo(&watching.screen),
        None,
        "there's nothing that they could do"
    );
    for (button, text, done) in [
        (
            "Take back",
            "fn main() {}\n",
            "Took back everything that this turn had changed in main.rs.",
        ),
        (
            "Put back",
            after,
            "Put back what was taken back in main.rs.",
        ),
    ] {
        let row = app.until(button, |screen| {
            let (row, offered, _) = undo(screen)?;
            (offered.as_deref() == Some(button)).then_some(row)
        });
        // Right after the last answer, it would be the second tap of two.
        std::thread::sleep(Duration::from_secs(1));
        app.order(Order::Undo {
            session: app.key(&talk),
            row,
            answer: None,
        });
        app.until(done, |screen| (undo(screen)?.2 == done).then_some(()));
        let file = fs::read_to_string(server.project().join("main.rs")).unwrap();
        assert_eq!(file, text);
        let is_back = button == "Take back";
        watching.until("what's different in the list", |screen| {
            let rows = &screen.talks[&talk.session].rows;
            let has_note = rows
                .iter()
                .any(|row| words(&row.content).contains("main.rs was taken back"));
            let says_it = undo(screen)
                .is_some_and(|(_, button, done)| button.is_none() && done == "Taken back");
            (has_note == is_back && says_it == is_back).then_some(())
        });
        // Whoever comes now gets the same.
        let mut later = server.client().await;
        later.open(&talk, Some(20)).await;
        let turns = &later.chat(&talk).turns;
        let has_same = |it: &Follower| (it.chat(&talk).turns == *turns).then_some(());
        there.until("the new line", has_same).await;
    }
    for app in [&app, &watching] {
        assert_eq!(app.screen.problems, [""; 0]);
    }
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

/// Somebody goes on reading in the underground, and Android has ended the app in the meantime.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_conversations_are_there_without_a_connection() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there
        .ask(&talk, &prompt("Go on", &[say("Answer 1.")]))
        .await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 1.");
    app.look(false);
    app.wait_for_file("app/talks", |text| text.contains("Answer 1."));
    line.set(Weather::Gone);
    line.forget();
    there
        .ask(&talk, &prompt("Go on", &[say("Answer 2.")]))
        .await;

    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 1.");
    app.until("since when that's from", |screen| {
        let about = &screen.talks[&talk.session].about;
        (about.since.is_some() && !about.is_coming).then_some(())
    });
    let find = |screen: &Screen, wanted: &str| {
        let rows = &screen.talks[&talk.session].rows;
        let row = rows.iter().find(|row| words(&row.content) == wanted)?;
        Some(row.id)
    };
    let first = find(&app.screen, "Answer 1.");

    line.set(Weather::Fine);
    app.wait_for_words(&talk, "Answer 2.");
    assert_eq!(find(&app.screen, "Answer 1."), first, "it's still the same");
    app.until("only what the host says", |screen| {
        screen.talks[&talk.session]
            .about
            .since
            .is_none()
            .then_some(())
    });
    assert_eq!(app.screen.problems, [""; 0]);

    // Nothing of a session stays here if it doesn't exist any more, also if it isn't among those that the
    // phone follows.
    app.close(&talk);
    for _ in 0..4 {
        let other = there.new_session(&server).await;
        app.until("the other session", |screen| {
            let mut all = screen.list.sessions.iter();
            all.any(|it| it.key.session == other.session).then_some(())
        });
        app.open(&other);
        app.close(&other);
    }
    let folder = app.folder.path().join("app/talks");
    let is_there = || {
        let mut files = fs::read_dir(&folder).unwrap().flatten();
        files.any(|file| file.file_name().to_str().unwrap().contains(talk.name()))
    };
    assert!(is_there());
    let delete = json!({ "channel": talk.session });
    let delete = there.client.request::<Value>("disposeSession", delete);
    delete.await.unwrap();
    wait_until("the end of its file", || !is_there());
}

/// Somebody reads what the phone has kept, and scrolls up to where that begins.
#[tokio::test(flavor = "multi_thread")]
async fn older_turns_come_after_reading_without_a_connection() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    for number in 1..=15 {
        let answer = say(&format!("Answer {number}."));
        there.ask(&talk, &prompt("Go on", &[answer])).await;
    }
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 15.");
    app.look(false);
    app.wait_for_file("app/talks", |text| text.contains("Answer 15."));
    line.set(Weather::Gone);
    line.forget();
    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 15.");
    let first = app.screen.talks[&talk.session].rows[0].id;
    app.order(Order::See {
        session: app.key(&talk),
        first,
        last: first,
        share: 0.0,
        is_end: false,
        is_moved: true,
    });
    // Now the phone has asked for them, and nobody has heard it.
    app.wait_until_state(|text| text.contains("\"places\""));
    line.set(Weather::Fine);
    app.wait_for_words(&talk, "Answer 5.");
}

/// A phone that computes without a break has an empty battery soon, and nobody sees why.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_rests_when_nothing_happens() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let [gone, talk] = [
        there.new_session(&server).await,
        there.new_session(&server).await,
    ];
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.until_it_rests("the list");

    app.open(&talk);
    let write = call("write", json!({ "path": "a.txt", "content": "a" }));
    app.send(
        &talk,
        &prompt("Write it", &[write, say("Done.")]),
        When::Now,
    );
    let read = app.read_question(&talk);
    app.until_it_rests("a question");
    app.answer(&talk, read, Answer::Allow);
    app.wait_for_words(&talk, "Done.");
    app.until_it_rests("a conversation");

    // It's deleted while its agent works, so there's always something new in it.
    app.open(&gone);
    let long = Step {
        pieces: 1000,
        pause: 5,
        ..say(&"word ".repeat(2000))
    };
    app.send(&gone, &prompt("Talk", &[long]), When::Now);
    app.wait_for_words(&gone, "word word");
    let delete = json!({ "channel": gone.session });
    let delete = there.client.request::<Value>("disposeSession", delete);
    delete.await.unwrap();
    app.until("that it's gone", |screen| {
        screen.talks[&gone.session].about.is_gone.then_some(())
    });
    app.until_it_rests("a deleted session");

    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.until("that nobody is there", |screen| {
        (screen.hosts[0].connection == Connection::Away).then_some(())
    });
    app.until_it_rests("a conversation without a connection");
    line.set(Weather::Fine);
    app.until_there();
    app.put_into_the_pocket();
    app.until_it_rests("a pocket");
}

/// Somebody has found the phone, and its owner locks it out. It may be in use at that moment, or only
/// listen quietly.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_phone_forgets_the_conversations() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let secret = prompt("A secret title", &[say("A secret.")]);
    there.ask(&talk, &secret).await;
    for is_in_use in [true, false] {
        let mut app = App::paired(&server, &line, Rights::Full).await;
        app.open(&talk);
        app.wait_for_words(&talk, "A secret.");
        app.order(Order::Write {
            session: app.key(&talk),
            text: "Half a thou".into(),
        });
        app.put_into_the_pocket();
        app.wait_for_file("app/talks", |text| text.contains("A secret."));
        app.wait_for_file("app/devices", |text| text.contains("A secret title"));
        there.ask(&talk, &secret).await;
        app.until("a notification", |screen| screen.notices.first().map(drop));
        if is_in_use {
            app.look(true);
            app.until("the second answer", |screen| {
                let rows = screen.talks[&talk.session].rows.iter();
                let answers = rows.filter(|row| words(&row.content) == "A secret.");
                (answers.count() == 2).then_some(())
            });
        }
        fine(&mut server.sepulkit(&["devices", "revoke", "phone"]));
        app.until("that it's locked out", |screen| {
            let is_locked_out = screen.hosts[0].alerts == Alerts::LockedOut;
            let is_empty = screen.list.sessions.is_empty() && screen.talks.is_empty();
            let is_over = !screen.list.is_coming && screen.notices.is_empty();
            (is_locked_out && is_empty && is_over).then_some(())
        });
        app.until_nothing_is_kept();
        // It was still on the screen. Usually, that's saved when somebody leaves it.
        app.look(false);
        app.close(&talk);
        std::thread::sleep(Duration::from_millis(300));
        assert!(app.what_is_kept().is_empty(), "it's back");
        // What the user has written isn't from there.
        app.wait_until_saved(|text| text.contains("Half a thou"));
    }
}

/// Android starts a lost phone's app again and again, also after its owner has locked it out. Nothing is
/// left to do then, and what's from another computer stays where it is. It may have been the only phone, and
/// then the computer doesn't even answer it any more.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_comes_back_to_a_phone_that_was_locked_out() {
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
    fine(&mut server.sepulkit(&["devices", "revoke", "phone"]));
    app.until("that it's locked out", |screen| {
        (screen.forgotten == 1 && screen.hosts[0].connection == Connection::LockedOut).then_some(())
    });
    app.until_nothing_is_kept();

    app.restart_in_the_pocket();
    app.order(Order::Listen { always: true });
    app.until("that it still is", |screen| {
        (screen.hosts.first()?.alerts == Alerts::LockedOut).then_some(())
    });
    assert_eq!(app.screen.forgotten, 0, "it's done already");

    app.let_days_pass(15);
    line.set(Weather::Gone);
    line.forget();
    app.restart();
    app.until("why it isn't there", |screen| {
        (screen.hosts.first()?.connection == Connection::LockedOut).then_some(())
    });
    assert_eq!(app.screen.list.sessions, []);
    // Android can bring somebody back to where the owner was.
    app.order(Order::Open {
        session: app.key(&talk),
        folder: None,
        chat: None,
    });
    app.until("the way out of there", |screen| {
        (screen.forgotten == 1).then_some(())
    });
    assert!(app.screen.talks.is_empty());
}

/// Somebody has locked out the wrong device. So they pair their phone again, and go on where they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_survives_that_somebody_locks_out_the_wrong_device() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.send(&talk, &prompt("Go on", &[say("Yes.")]), When::Now);
    app.wait_until_saved(|text| text.contains("Go on"));
    fine(&mut server.sepulkit(&["devices", "revoke", "phone"]));
    line.set(Weather::Fine);
    app.until("that it's locked out", |screen| {
        (screen.hosts[0].connection == Connection::LockedOut).then_some(())
    });
    app.order(Order::Pair {
        address: line.address.to_string(),
        code: show_code(&server, Rights::Full).await,
    });
    app.until_paired();
    app.open(&talk);
    app.wait_for_words(&talk, "Yes.");
    assert_eq!(server.requests().len(), 1);
}

/// A phone that's lost and has no network can't hear that it's locked out. So after two weeks, nothing
/// stays. Mostly, only the computer was away for so long, and then everything comes back with it.
#[tokio::test(flavor = "multi_thread")]
async fn after_two_weeks_nothing_of_a_computer_stays() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there
        .ask(&talk, &prompt("A title", &[say("An answer.")]))
        .await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "An answer.");
    app.order(Order::Write {
        session: app.key(&talk),
        text: "Half a thou".into(),
    });
    app.wait_until_saved(|text| text.contains("Half a thou"));
    app.put_into_the_pocket();
    app.wait_for_file("app/talks", |text| text.contains("An answer."));
    app.wait_for_file("app/devices", |text| text.contains("A title"));
    app.wait_until_heard(|text| text.contains("true"));
    line.set(Weather::Gone);
    line.forget();
    for (days, is_kept) in [(13, true), (15, false)] {
        app.let_days_pass(days);
        app.restart_in_the_pocket();
        app.order(Order::Listen { always: true });
        // What the user has written stays, and they still find it.
        let expected = match is_kept {
            true => ("A title", Section::Rest),
            false => ("Half a thou", Section::Unsent),
        };
        app.until("the list", |screen| {
            let sessions = screen.list.sessions.iter();
            let sessions: Vec<_> = sessions.map(|it| (&*it.title, it.section)).collect();
            let is_right = screen.hosts.first()?.is_forgotten != is_kept;
            (is_right && sessions == [expected]).then_some(())
        });
        if !is_kept {
            // It only knows when there was something new.
            wait_until("nothing else of it", || {
                let mut files = app.what_is_kept().into_iter();
                files.all(|file| file.parent().unwrap().ends_with("heard"))
            });
        }
    }

    // Meanwhile, an agent has asked something, and it rings as soon as the phone hears that.
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    there
        .prompt(&talk, "late", &prompt("Write it", &[write]))
        .await
        .unwrap();
    there.question(&talk).await;
    // The host waits for a moment before it says so, and then it wouldn't be the first thing.
    std::thread::sleep(Duration::from_secs(3));
    line.set(Weather::Fine);
    app.until("a ring", |screen| screen.rings.first().map(drop));
    // If somebody has found the phone, that has to go, although nobody has opened the app since then.
    fine(&mut server.sepulkit(&["devices", "revoke", "phone"]));
    app.until("no notification", |screen| {
        screen.notices.is_empty().then_some(())
    });
    app.until_nothing_is_kept();
}

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_millis().try_into().unwrap()
}

/// While a phone is in a pocket, it only hears what needs the user. What it knows of a conversation is from
/// before that. It may also be asleep when the computer goes, and only find out much later.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_looks_newer_than_it_is() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let answer = |text: &str| prompt("Go on", &[say(text)]);
    there.ask(&talk, &answer("Answer 1.")).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 1.");
    app.put_into_the_pocket();
    let in_the_pocket = now();
    there.ask(&talk, &answer("Answer 2.")).await;
    app.until("a notification", |screen| screen.notices.first().map(drop));
    line.set(Weather::Gone);
    line.forget();
    let gone = now();
    app.look(true);
    let seen = app.until("that nobody is there", |screen| {
        let host = &screen.hosts[0];
        let is_away = host.connection == Connection::Away && host.alerts == Alerts::Away;
        is_away.then_some(host.seen.unwrap())
    });
    assert!(in_the_pocket <= seen && seen <= gone);
    let since = app.screen.talks[&talk.session].about.since.unwrap();
    assert!(since <= in_the_pocket);
}

/// Somebody looks into a few conversations without a connection. Nobody has heard that, so later, the
/// phone has to say that it doesn't need the first ones any more. Otherwise, they'd keep it busy.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_left_without_a_connection_isnt_followed() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let mut talks = Vec::new();
    for _ in 0..5 {
        talks.push(there.new_session(&server).await);
    }
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.until("all sessions", |screen| {
        (screen.list.sessions.len() == talks.len()).then_some(())
    });
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    for talk in &talks {
        let session = app.key(talk);
        app.order(Order::Open {
            session: session.clone(),
            folder: None,
            chat: None,
        });
        app.order(Order::Close { session });
    }
    line.set(Weather::Fine);
    app.until_there();
    app.until_it_rests("all of it");
    let long = prompt(
        "Go on",
        &[Step {
            pieces: 200,
            pause: 2,
            ..say(&"One more word. ".repeat(100))
        }],
    );
    let mut passed = Vec::new();
    for talk in [&talks[4], &talks[0]] {
        let before = line.passed();
        there.ask(talk, &long).await;
        passed.push(line.passed() - before);
    }
    assert!(passed[1] * 4 < passed[0], "{passed:?}");
}

/// Android has ended the app while the user forgot their computer. So that isn't in the list any more, but
/// everything about it is still there.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_waits_for_a_computer_that_nobody_knows() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.send(&talk, "From long ago", When::Now);
    app.wait_until_saved(|text| text.contains("From long ago"));
    app.end();
    fs::write(app.folder.path().join("remote-hosts.json"), "[]").unwrap();
    app.restart();
    let drafts = app.folder.path().join("app/drafts");
    app.until_nothing_is_kept();
    wait_until("no drafts", || {
        fs::read_dir(&drafts).map_or(0, Iterator::count) == 0
    });
    line.set(Weather::Fine);
    app.order(Order::Pair {
        address: line.address.to_string(),
        code: show_code(&server, Rights::Full).await,
    });
    app.until_paired();
    app.open(&talk);
    app.send(&talk, &prompt("Now", &[say("Yes.")]), When::Now);
    app.wait_for_words(&talk, "Yes.");
    assert_eq!(server.requests().len(), 1);
}

/// Without a connection, nobody can have seen what's new in a session.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_was_on_the_screen_counts_as_seen() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there
        .ask(&talk, &prompt("Go on", &[say("Answer 1.")]))
        .await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let section = |screen: &Screen| screen.list.sessions.first().map(|it| it.section);
    app.until("something new", |screen| {
        (section(screen) == Some(Section::New)).then_some(())
    });
    // The list has to be on the disk, too.
    app.wait_for_file("app/devices", |text| text.contains(&talk.session));
    line.set(Weather::Gone);
    line.forget();
    app.restart();
    app.until("the list", |screen| {
        (section(screen).is_some() && !screen.hosts.is_empty()).then_some(())
    });
    app.open(&talk);
    app.close(&talk);
    app.order(Order::List {
        search: String::new(),
        most: 1,
        is_archive: false,
        open_runs: Vec::new(),
        has_mentions: false,
        full: Vec::new(),
        open: Vec::new(),
    });
    line.set(Weather::Fine);
    app.until_there();
    app.until("what the host says", |screen| {
        assert_eq!(section(screen), Some(Section::New));
        (screen.hosts[0].alerts == Alerts::On).then_some(())
    });
    app.open(&talk);
    app.until("that it was seen", |screen| {
        (section(screen) == Some(Section::Rest)).then_some(())
    });
}

/// After a long break, a host sends only the newest turns. Whoever was reading an older one is still
/// there, and doesn't see anything move.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_break_leaves_everybody_where_they_were() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    for number in 1..=25 {
        let answer = say(&format!("Answer {number}."));
        there.ask(&talk, &prompt("Go on", &[answer])).await;
    }
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "Answer 25.");
    let session = app.key(&talk);
    let find = |screen: &Screen, wanted: &str| {
        let rows = &screen.talks[&talk.session].rows;
        let row = rows.iter().find(|row| words(&row.content) == wanted)?;
        Some(row.id)
    };
    let look_at = |app: &App, row: u32| {
        app.order(Order::See {
            session: session.clone(),
            first: row,
            last: row,
            share: 0.0,
            is_end: false,
            is_moved: true,
        });
    };
    let mut first = 16;
    while find(&app.screen, "Answer 3.").is_none() {
        let row = app.until("older turns", |screen| {
            find(screen, &format!("Answer {first}."))
        });
        look_at(&app, row);
        first -= 1;
    }
    let reads = find(&app.screen, "Answer 3.").unwrap();
    look_at(&app, reads);
    app.wait_until_state(|text| text.contains("\"places\""));

    server.kill_host();
    server.start_host();
    let mut there = server.client().await;
    there.open(&talk, Some(1)).await;
    there
        .ask(&talk, &prompt("Go on", &[say("Answer 26.")]))
        .await;
    app.until("what's new", |screen| {
        assert_eq!(find(screen, "Answer 3."), Some(reads), "it's still there");
        find(screen, "Answer 26.")
    });
    assert_eq!(app.screen.problems, [""; 0]);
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
    app.answer(&talk, (question, 0), Answer::Allow);
    app.until("a reason", |screen| screen.problems.first().cloned());
    assert!(!server.project().join("a.txt").exists());
    let (_, ticket) = app.read_question(&talk);
    app.answer(&talk, (question, ticket + 1), Answer::AllowAll);
    app.until("another reason", |screen| screen.problems.get(1).cloned());
    app.answer(&talk, (question, ticket), Answer::Allow);
    wait_until("the file", || server.project().join("a.txt").exists());
}

/// If the computer is out of reach, an answer would only count much later, when nobody expects it any
/// more. So it doesn't count, and the user gets to know that at once.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_allowed_while_nobody_can_hear_it() {
    for answer in [Answer::Allow, Answer::AllowAll] {
        answer_without_a_connection(answer).await;
    }
}

async fn answer_without_a_connection(answer: Answer) {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(&talk, &prompt("Write it", &[write]), When::Now);
    let read = app.read_question(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection == Connection::Away).then_some(())
    });
    app.answer(&talk, read, answer);
    let problem = app.until("a reason", |screen| refusal(screen, &talk));
    assert!(
        problem.ends_with(" isn't there at the moment."),
        "{problem}"
    );
    line.set(Weather::Fine);
    app.until_there();
    assert!(!server.project().join("a.txt").exists());
    app.forget_what_was_read(&talk);
    let read = app.read_question(&talk);
    app.answer(&talk, read, answer);
    wait_until("the file", || server.project().join("a.txt").exists());
}

/// Why the answer to a question didn't get through.
fn refusal(screen: &Screen, talk: &Talk) -> Option<String> {
    let mut rows = screen.talks[&talk.session].rows.iter();
    rows.find_map(|row| match &row.content {
        Content::Choice { problem, .. } => problem.clone(),
        _ => None,
    })
}

/// Whether a question on the screen can be answered with "Allow all", and for what that would count.
fn offers_all(screen: &Screen, talk: &Talk) -> Option<Option<Scope>> {
    let mut rows = screen.talks.get(&talk.session)?.rows.iter();
    rows.find_map(|row| match row.content {
        Content::Choice { offers_all, .. } => Some(offers_all),
        _ => None,
    })
}

/// Whoever is tired of saying yes says it once. From then on, nothing asks in this session, until they
/// want that again.
#[tokio::test(flavor = "multi_thread")]
async fn everything_can_be_allowed_from_the_phone() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.send(&talk, &risky("a"), When::Now);
    let read = app.read_question(&talk);
    assert_eq!(offers_all(&app.screen, &talk), Some(Some(Scope::Session)));
    app.until_allows(&talk, AllowsAll::No);
    app.answer(&talk, read, Answer::AllowAll);
    // Its second call doesn't ask any more.
    app.wait_for_words(&talk, "a is done.");
    app.until_allows(&talk, AllowsAll::Here);
    assert_eq!(
        there.list().await[0].meta.as_ref().unwrap()["sepulkit"]["allowsAll"],
        true
    );

    app.order(Order::AskAgain {
        session: app.key(&talk),
    });
    app.until_allows(&talk, AllowsAll::No);
    app.send(&talk, &risky("b"), When::Now);
    app.read_question(&talk);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Starts a run of this automation as soon as the last one is over. Returns its session.
fn run(server: &Rig, name: &str) -> Talk {
    let mut started = None;
    wait_until("the end of the last run", || {
        let done = remote::run(&mut server.sepulkit(&["automation", "run", name, "--no-wait"]));
        let is_at_work = done.err.contains("It's at work already");
        assert!(done.code == 0 || is_at_work, "{done:?}");
        started = (!is_at_work).then(|| Talk::named(done.out.trim()));
        started.is_some()
    });
    started.unwrap()
}

/// Each run of an automation has a session of its own, but there's one choice for all of them. Here, they go
/// by the session of the agent that has set it up, where the user has allowed everything. "Ask me again" is
/// a no all the same, and so is the next yes for all of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_on_the_phone_is_for_all_runs_of_an_automation() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let agent = there.new_session(&server).await;
    allow(&there, &agent.session, Some(true)).await.unwrap();
    let build = [
        "automation",
        "add",
        "Build",
        "--when",
        "every day at 9:00",
        &risky("build"),
    ];
    let added = as_agent(agent.name(), &mut server.sepulkit(&build));
    assert_eq!(added.code, 0, "{added:?}");
    let mut app = App::paired(&server, &line, Rights::Full).await;

    let first = run(&server, "Build");
    app.open(&first);
    app.wait_for_words(&first, "build is done.");
    app.until_allows(&first, AllowsAll::Here);
    assert_eq!(app.scope(&first), Scope::AllRuns);
    app.order(Order::AskAgain {
        session: app.key(&first),
    });
    app.until_allows(&first, AllowsAll::No);

    let second = run(&server, "Build");
    app.open(&second);
    let read = app.read_question(&second);
    assert_eq!(offers_all(&app.screen, &second), Some(Some(Scope::AllRuns)));
    app.answer(&second, read, Answer::AllowAll);
    app.wait_for_words(&second, "build is done.");
    app.until_allows(&second, AllowsAll::Here);

    let third = run(&server, "Build");
    app.open(&third);
    app.wait_for_words(&third, "build is done.");
    app.until_allows(&first, AllowsAll::Here);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// What runs only once has no other runs, so it's only about this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_about_a_single_run_says_so() {
    let (server, line) = server().await;
    let once = [
        "automation",
        "add",
        "Once",
        "--when",
        "tomorrow at 9:00",
        &risky("once"),
    ];
    fine(&mut server.sepulkit(&once));
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let talk = run(&server, "Once");
    app.open(&talk);
    app.until("the button", |screen| {
        (offers_all(screen, &talk)? == Some(Scope::Run)).then_some(())
    });
    let read = app.read_question(&talk);
    app.answer(&talk, read, Answer::AllowAll);
    app.wait_for_words(&talk, "once is done.");
    app.until_allows(&talk, AllowsAll::Here);
    assert_eq!(app.scope(&talk), Scope::Run);
    app.order(Order::AskAgain {
        session: app.key(&talk),
    });
    app.until_allows(&talk, AllowsAll::No);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Nobody knows yet that the network is gone when the user taps on "Allow all". Then they say no at the
/// computer. That's their last word, however late the other one arrives there.
#[tokio::test(flavor = "multi_thread")]
async fn allow_all_does_not_count_after_a_no() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.send(&talk, &risky("a"), When::Now);
    let read = app.read_question(&talk);
    let question = there.question(&talk).await;
    line.set(Weather::Gone);
    app.answer(&talk, read, Answer::AllowAll);
    there.answer(&talk, &question, false, None).await.unwrap();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    line.set(Weather::Fine);
    app.until_there();
    // So the next call asks as well.
    let read = app.read_question(&talk);
    app.answer(&talk, read, Answer::Deny);
    app.wait_for_words(&talk, "a is done.");
    app.until_allows(&talk, AllowsAll::No);
    assert!(!server.project().join("a.txt").exists());
}

/// It got lost on its way. Nothing keeps it until there's a connection again, and the user hears that.
/// Whoever wants to be asked again doesn't have to care.
#[tokio::test(flavor = "multi_thread")]
async fn allow_all_does_not_wait_for_a_connection() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.send(&talk, &risky("a"), When::Now);
    let read = app.read_question(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.answer(&talk, read, Answer::AllowAll);
    let problem = app.until("a reason", |screen| refusal(screen, &talk));
    assert!(problem.contains("may have been done"), "{problem}");
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    line.set(Weather::Fine);
    app.until_there();
    app.forget_what_was_read(&talk);
    let read = app.read_question(&talk);
    app.until_allows(&talk, AllowsAll::No);
    app.answer(&talk, read, Answer::AllowAll);
    app.wait_for_words(&talk, "a is done.");
    app.until_allows(&talk, AllowsAll::Here);

    line.set(Weather::Gone);
    line.forget();
    app.order(Order::AskAgain {
        session: app.key(&talk),
    });
    line.set(Weather::Fine);
    app.until_allows(&talk, AllowsAll::No);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// The user has allowed everything in all sessions. The phone says so, and one session can be different.
#[tokio::test(flavor = "multi_thread")]
async fn what_counts_for_all_sessions_counts_on_the_phone() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.send(&talk, &risky("a"), When::Now);
    app.read_question(&talk);
    allow(&there, HOST, Some(true)).await.unwrap();
    app.wait_for_words(&talk, "a is done.");
    app.until_allows(&talk, AllowsAll::Everywhere);

    // In a new session, nobody claims that the agent would ask.
    app.order(Order::WorkIn {
        host: app.screen.hosts[0].id.clone(),
        folder: server.project().to_string_lossy().into_owned(),
        session: None,
    });
    let (session, folder) = app.until("a new session", |screen| screen.begun.clone());
    let new = Talk::named(session.session.rsplit('/').next().unwrap());
    app.order(Order::Open {
        session,
        folder: Some(folder),
        chat: None,
    });
    let note = app.until("the question whether it's trusted", |screen| {
        let about = &screen.talks.get(&new.session)?.about;
        let note = about.notes.first().filter(|it| it.way == Way::Trust)?;
        (about.allows_all == AllowsAll::Everywhere).then(|| note.text.clone())
    });
    assert!(
        note.ends_with("because you allow all in all sessions."),
        "{note}"
    );

    app.order(Order::AskAgain {
        session: app.key(&talk),
    });
    app.until_allows(&talk, AllowsAll::No);
    app.send(&talk, &risky("b"), When::Now);
    let read = app.read_question(&talk);
    app.answer(&talk, read, Answer::AllowAll);
    app.wait_for_words(&talk, "b is done.");
    app.until_allows(&talk, AllowsAll::Everywhere);
    // It's like all others again, so it asks as soon as they do.
    allow(&there, HOST, Some(false)).await.unwrap();
    app.until_allows(&talk, AllowsAll::No);
    assert_eq!(app.screen.problems, [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_that_only_watches_sees_that_nothing_asks() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::ViewOnly).await;
    app.open(&talk);
    there.prompt(&talk, "a", &risky("a")).await.unwrap();
    let offers = app.until("a question", |screen| offers_all(screen, &talk));
    assert_eq!(offers, None);
    allow(&there, &talk.session, Some(true)).await.unwrap();
    app.wait_for_words(&talk, "a is done.");
    app.until_allows(&talk, AllowsAll::Here);
    app.order(Order::AskAgain {
        session: app.key(&talk),
    });
    let problem = app.until("a reason", |screen| screen.problems.first().cloned());
    assert!(problem.contains("only watch"), "{problem}");
    there.prompt(&talk, "b", &risky("b")).await.unwrap();
    app.wait_for_words(&talk, "b is done.");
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
    app.look(true);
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

/// What's new counts as seen if it was on the screen and somebody had the app in front of them. While they leave, it's
/// still there for a moment. And if something else ends while the phone sleeps, Android starts the app.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_has_seen_what_was_not_in_front_of_them() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let (talk, other) = (
        there.new_session(&server).await,
        there.new_session(&server).await,
    );
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.order(Order::Listen { always: true });
    app.open(&talk);
    app.order(Order::Front { is_in_front: false });
    there.ask(&talk, &prompt("Say it", &[say("One.")])).await;
    app.until("the answer", |screen| screen.rings.first().map(drop));
    for is_visible in [false, true, false] {
        app.order(Order::Look { is_visible });
    }
    there.ask(&other, &prompt("Say more", &[say("Two.")])).await;
    app.until("another one", |screen| screen.rings.get(1).map(drop));
    let title = |title: &str| (NoticeKind::Done, title.to_owned());
    assert_eq!(app.screen.rings, [title("Say it"), title("Say more")]);
    assert_eq!(app.screen.notices.len(), 2);

    // They tap on the second one. The first one was the last thing on the screen, but they only pass it.
    let is_read = |screen: &Screen, talk: &Talk| {
        let mut all = screen.list.sessions.iter();
        let it = all.find(|it| it.key.session == talk.session);
        it.unwrap().is_read
    };
    app.at(Some(&other));
    app.look(true);
    app.open(&other);
    app.order(Order::Close {
        session: app.key(&talk),
    });
    app.until("that it's read", |screen| {
        is_read(screen, &other).then_some(())
    });
    let [notice] = &app.screen.notices[..] else {
        panic!("{:?}", app.screen.notices);
    };
    assert_eq!(notice.title, "Say it");
    app.close(&other);
    app.until("no notification", |screen| {
        screen.notices.is_empty().then_some(())
    });
    assert!(!is_read(&app.screen, &talk), "it's only in the list");
}

/// Somebody plays in a panel or looks at the settings while their agent works. Nothing there says that it needs them.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_looks_at_something_else_in_the_app_hears_it() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.at(None);
    app.order(Order::Close {
        session: app.key(&talk),
    });
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    let text = prompt("Write it", &[write]);
    there.prompt(&talk, "p", &text).await.unwrap();
    app.until("the question", |screen| screen.rings.first().map(drop));

    app.open(&talk);
    app.until("no notification", |screen| {
        screen.notices.is_empty().then_some(())
    });
}

/// The computer is out of reach, so what's on the screen is older than the question. Nobody has seen that before the
/// list or the conversation has it, too.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_sees_something_old_has_not_seen_what_is_new() {
    for is_open in [false, true] {
        let (server, line) = server().await;
        let mut there = server.client().await;
        let talk = there.new_session(&server).await;
        there.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
        let mut app = App::paired(&server, &line, Rights::Full).await;
        if is_open {
            app.open(&talk);
            app.wait_for_words(&talk, "Hi.");
        } else {
            // It already says that there's something new.
            app.until("its row", |screen| {
                let row = screen.list.sessions.first()?;
                (row.state == State::New).then_some(())
            });
        }
        app.put_into_the_pocket();
        let write = call("write", json!({ "path": "a.txt", "content": "x" }));
        let text = prompt("Write it", &[write]);
        there.prompt(&talk, "p", &text).await.unwrap();
        app.until("the question", |screen| screen.rings.first().map(drop));
        line.set(Weather::Gone);
        line.forget();
        app.look(true);
        // At first, it looks for it.
        for is_away in [false, true] {
            app.until("that nobody is there", |screen| {
                let connection = screen.hosts[0].connection;
                ((connection == Connection::Away) == is_away).then_some(())
            });
        }
        assert_eq!(app.screen.notices.len(), 1);
        line.set(Weather::Fine);
        app.order(Order::NetworkChanged);
        app.until("no notification", |screen| {
            screen.notices.is_empty().then_some(())
        });
    }
}

/// Android 10 covers the app while somebody shows their finger for an answer. So the question rings at that moment.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_takes_its_notification_along() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.order(Order::Front { is_in_front: false });
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    app.send(&talk, &prompt("Write it", &[write]), When::Now);
    let read = app.read_question(&talk);
    app.until("a notification", |screen| screen.notices.first().map(drop));
    app.answer(&talk, read, Answer::Allow);
    app.until("no notification", |screen| {
        screen.notices.is_empty().then_some(())
    });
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
    app.until("it in the list", |screen| {
        let mut rows = screen.list.sessions.iter();
        let row = rows.find(|row| row.key.session == old.session)?;
        (row.state == State::New).then_some(())
    });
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
    let read = app.read_question(&talk);
    app.answer(&talk, read, Answer::Allow);
    app.look(false);
    wait_until("the file", || server.project().join("a.txt").exists());

    app.look(true);
    app.until_there();
    line.set(Weather::Gone);
    line.forget();
    app.send(&talk, &prompt("Later", &[say("It's later.")]), When::Later);
    app.wait_until_saved(|text| text.contains("It's later."));
    app.look(false);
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
    app.look(false);
    app.until("sleep", |screen| {
        let host = screen.hosts.first()?;
        let is_silent = host.connection != Connection::There && host.alerts == Alerts::Off;
        (is_silent && !screen.is_awake).then_some(())
    });
    // The goodbye of the last connection is still on its way.
    std::thread::sleep(Duration::from_millis(500));
    let before = line.passed();
    there.ask(&talk, &prompt("Missed", &[say("One.")])).await;
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(line.passed(), before);

    // It's in the list, so nobody has to hear of it.
    app.look(true);
    app.wait_for_words(&talk, "One.");
    there.ask(&other, &prompt("Heard", &[say("Two.")])).await;
    app.until("another one", |screen| screen.rings.first().map(drop));
    assert_eq!(app.screen.rings, [(NoticeKind::Done, "Heard".to_owned())]);
    app.close(&talk);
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
        id: second.id,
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
    let file = last.picture.as_ref().unwrap();
    assert_eq!(fs::read(file).unwrap(), picture(3));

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

/// A recording, for example. The agent gets the path that it has on the computer, so all of its tools can work
/// with it.
#[tokio::test(flavor = "multi_thread")]
async fn files_arrive_before_their_prompt() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.attach(&talk, "Voice 1.ogg", b"one");
    app.attach(&talk, "Voice 2.ogg", b"two");
    let attached = |screen: &Screen| -> Vec<Attached> {
        let attached = &screen.talks[&talk.session].attached;
        attached.clone()
    };
    let [first, second] = &attached(&app.screen)[..] else {
        panic!("{:?}", attached(&app.screen));
    };
    assert_eq!((&first.picture, &second.picture), (&None, &None));
    let detach = Order::Detach {
        session: app.key(&talk),
        id: second.id.clone(),
    };
    app.wait_until_saved(|text| text.contains("Voice 2.ogg"));
    app.order(detach);
    app.wait_until_saved(|text| text.contains("Voice 1.ogg") && !text.contains("Voice 2.ogg"));
    let files = app.folder.path().join("app/files");
    wait_until("the end of the second file", || {
        fs::read_dir(&files).is_ok_and(|files| files.count() == 1)
    });
    app.restart();
    app.until("the device", |screen| screen.hosts.first().map(drop));
    app.open(&talk);
    app.until("the file", |screen| {
        (attached(screen).len() == 1).then_some(())
    });

    app.send(&talk, "Listen", When::Now);
    app.until("an empty field", |screen| {
        attached(screen).is_empty().then_some(())
    });
    app.wait_until_saved(|text| text.contains("Listen"));
    let before = app.saved();
    app.restart();
    line.set(Weather::Fine);
    app.until_there();
    app.open(&talk);
    app.wait_for_words(&talk, "Deterministic echo: Listen");
    there.open(&talk, None).await;
    let text = &there.chat(&talk).turns[0].message.text;
    let [words, path, ""] = text.split('`').collect::<Vec<_>>()[..] else {
        panic!("{text}");
    };
    assert_eq!(words, "Listen\n");
    assert!(path.ends_with("Voice 1.ogg"), "{path}");
    assert_eq!(fs::read(path).unwrap(), b"one");
    // The phone doesn't need them any more.
    wait_until("the end of the files on the phone", || {
        let files = fs::read_dir(app.folder.path().join("app/files"));
        files.is_ok_and(|mut files| files.next().is_none())
    });
    assert_eq!(app.screen.problems, [""; 0]);

    // If the app had been ended before it knew that, it would send the same again.
    app.restart_with(before);
    app.look(true);
    app.until_there();
    app.open(&talk);
    app.send(&talk, "And now?", When::Now);
    app.wait_for_words(&talk, "Deterministic echo: And now?");
    there.open(&talk, None).await;
    assert_eq!(there.chat(&talk).turns.len(), 2);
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

/// What's above the prompt about it: the line about all of them, and for each command what it's for
/// or how it has ended.
fn strip(screen: &Screen, talk: &Talk) -> Vec<String> {
    let Some(strip) = screen.talks[&talk.session].about.background.clone() else {
        return Vec::new();
    };
    let about = strip.commands.into_iter().map(|command| command.about);
    strip.head.into_iter().chain(about).collect()
}

/// Commands that go on when their calls have returned. Stopping the agent doesn't stop them.
#[tokio::test(flavor = "multi_thread")]
async fn the_phone_shows_and_stops_what_goes_on_in_the_background() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let session = app.key(&talk);
    for id in ["server", "build", "long", "other"] {
        server.hold(id);
    }
    let until_strip = |app: &mut App, expected: &[&str]| {
        app.until(&format!("{expected:?}"), |screen| {
            (strip(screen, &talk) == expected).then_some(())
        });
    };
    let show_output = |app: &mut App, expected: &str| {
        let strip = app.screen.talks[&talk.session].about.background.clone();
        app.order(Order::ShowOutput {
            session: session.clone(),
            command: Some(strip.unwrap().commands[0].id.clone()),
        });
        app.until("its output", |screen| {
            let strip = screen.talks[&talk.session].about.background.as_ref()?;
            let output = strip.commands[0].output.as_ref()?;
            output.starts_with(expected).then_some(())
        });
    };
    let is_listed = |app: &mut App, section: Section, background: InBackground| {
        app.until("its place in the list", |screen| {
            let mut all = screen.list.sessions.iter();
            let it = all.find(|it| it.key.session == talk.session)?;
            (it.section == section && it.background == background).then_some(())
        });
    };

    let both = script::calls([
        (
            "run",
            json!({ "id": "server", "lines": 2, "background": "server" }),
        ),
        ("run", json!({ "id": "build", "background": "task" })),
    ]);
    let start = prompt("Start both", &[both, say("They run.")]);
    app.send(&talk, &start, When::Now);
    app.wait_for_words(&talk, "They run.");
    let all = ["2 in the background", "server", "the agent waits for it"];
    until_strip(&mut app, &all);
    // It's going to work again.
    is_listed(&mut app, Section::Working, InBackground::Runs);
    show_output(&mut app, "line 0 of server\nline 1 of server");

    let endless = prompt("Work", &[call("run", json!({ "id": "long" }))]);
    app.send(&talk, &endless, When::Now);
    server.command("long").await;
    app.until("the button for that", |screen| {
        screen.talks[&talk.session].about.turn.clone()
    });
    let until_waiting = |app: &mut App, note: &str| {
        app.until(note, |screen| {
            let waiting = &screen.talks[&talk.session].about.waiting;
            let found = waiting.iter().find(|prompt| prompt.note == note);
            found.map(|prompt| prompt.id.clone())
        })
    };
    app.send(&talk, "And then?", When::Later);
    until_waiting(&mut app, "After this turn");
    app.order(Order::Stop {
        session: session.clone(),
    });
    let stopped = "The agent has stopped, but this goes on:";
    until_strip(&mut app, &[stopped, "server", ""]);
    let held = until_waiting(&mut app, "Waits for you");
    app.order(Order::TakeBack {
        session: session.clone(),
        prompt: held,
    });
    app.order(Order::StopBackground {
        session: session.clone(),
        command: None,
    });
    until_strip(&mut app, &[]);
    assert_eq!(server.ledger()["server"], (1, 0));
    assert_eq!(server.ledger()["build"], (1, 0));

    let other = call("run", json!({ "id": "other", "background": "server" }));
    let other = prompt("Start another one", &[other, say("Here it is.")]);
    app.send(&talk, &other, When::Now);
    app.wait_for_words(&talk, "Here it is.");
    server.command("other").await;
    server.release("other");
    until_strip(&mut app, &["has ended with exit code 0"]);
    is_listed(&mut app, Section::Rest, InBackground::HasEnded);
    show_output(&mut app, "other is done");
    let ended = app.screen.talks[&talk.session].about.background.clone();
    app.order(Order::HideEnd {
        session: session.clone(),
        command: ended.unwrap().commands[0].id.clone(),
    });
    until_strip(&mut app, &[]);
    assert!(app.screen.problems.is_empty());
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
    let mut notes = all.iter().map(|prompt| &*prompt.note);
    assert!(notes.all(|note| note == "Waits for the connection"));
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
        chat: None,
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

/// Meanwhile, an automation begins in the same conversation and asks something. Whoever writes in the underground
/// can't know that, so this isn't the answer, and it doesn't end the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_comes_late_from_the_phone_does_not_end_a_run() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.send(&talk, &prompt("Also this", &[say("Fine.")]), None);
    server.hold("look");
    let look = call("run", json!({ "id": "look", "ask": true }));
    let look = prompt("Look", &[look, say("Nothing new.")]);
    let when = "every day at 9:00";
    let look = [
        "add",
        "Look",
        "--when",
        when,
        "--session",
        talk.name(),
        &look,
    ];
    fine(server.sepulkit(&["automation"]).args(look));
    run(&server, "Look");
    let question = there.question(&talk).await;
    line.set(Weather::Fine);
    app.until("the prompt at the computer", |screen| {
        let waiting = &screen.talks[&talk.session].about.waiting;
        (waiting.len() == 1 && waiting[0].note == "After this turn").then_some(())
    });
    there.answer(&talk, &question, true, None).await.unwrap();
    app.until("a word about the run", |screen| {
        let about = &screen.talks[&talk.session].about;
        (about.usual == When::Later && !about.is_asking).then_some(())
    });
    server.release("look");
    app.wait_for_words(&talk, "Fine.");
    let turns = there.until("both turns", |it| {
        let turns = it.chat(&talk).turns.iter().map(text).collect::<Vec<_>>();
        (turns.len() == 2).then_some(turns)
    });
    assert_eq!(turns.await, ["Nothing new.", "Fine."]);
    assert_eq!(server.ledger()["look"], (1, 1));
}

/// Somebody gets a later version of the app while their computer is away. `tests/phones` has what
/// earlier versions have left on a phone. **Never change these files.** If this fails, the code has
/// to change, because people have files like that. For those of another version, `.gitleaksignore` needs a
/// line, too: the public key of the computer looks like a secret.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_version_finds_everything_that_an_earlier_one_has_saved() {
    let phones = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/phones");
    for phone in fs::read_dir(phones).unwrap().flatten() {
        let (server, line) = server().await;
        let mut there = server.client().await;
        let cache = Talk::named("01a2c36c-bb94-70d8-a131-36ff452e3773");
        let log = Talk::named("01a2c2fe-bd8b-74cf-927b-36b00a85761e");
        for talk in [&cache, &log] {
            there.create(talk, &server.project()).await.unwrap();
            there.open(talk, None).await;
        }
        let answer = (1..=40).map(|number| format!("Paragraph {number}."));
        let answer = say(&answer.collect::<Vec<_>>().join("\n\n"));
        let turn = "01a2c36c-bbb0-75e3-898c-8eff21d3ffea";
        let text = prompt("Why is the cache slow?", &[answer]);
        there.prompt(&cache, turn, &text).await.unwrap();
        there.end_of(&cache, turn).await;
        let mut app = App::paired(&server, &line, Rights::Full).await;
        line.set(Weather::Gone);
        line.forget();

        app.update(&phone.path(), &server.project());
        let unsent = app.until("what isn't sent yet", |screen| {
            let all = screen.list.sessions.iter();
            let unsent = all.filter(|it| it.section == Section::Unsent);
            let unsent: Vec<_> = unsent.map(|it| (it.title.clone(), it.state)).collect();
            (unsent.len() == 2).then_some(unsent)
        });
        let expected = [
            ("A new session that is not sent".to_owned(), State::Draft),
            ("A new session that waits".to_owned(), State::Waits),
        ];
        assert_eq!(unsent, expected);
        assert_eq!(app.screen.hosts[0].name, "studio");
        app.order(Order::Open {
            session: app.key(&cache),
            folder: None,
            chat: None,
        });
        let picture = app.until("the draft with its picture", |screen| {
            let talk = screen.talks.get(&cache.session)?;
            let is_there = talk.draft == "A draft about the cache";
            talk.attached.first().filter(|_| is_there).cloned()
        });
        assert_eq!(picture.name.as_deref(), Some("made-up.png"));

        line.set(Weather::Fine);
        let place = app.until("the place", |screen| screen.talks[&cache.session].place);
        let mut rows = app.screen.talks[&cache.session].rows.iter();
        let row = rows.find(|row| row.id == place.row).unwrap();
        assert_eq!(
            (words(&row.content).as_str(), place.share),
            ("Paragraph 6.", 0.5)
        );

        // The computer has to know them by the ID that they've always had. Then they count once.
        let new = Talk::named("01a2c44b-3854-7789-906f-b73ace7f2e50");
        app.until("the new session", |screen| {
            let mut all = screen.list.sessions.iter();
            let session = all.find(|it| it.key.session == new.session)?;
            (session.section != Section::Unsent).then_some(())
        });
        there.open(&new, None).await;
        for (talk, id) in [
            (&log, "01a2c44a-d0fd-73b1-9930-768dd9792941"),
            (&new, "01a2c44b-ad71-73bc-83d8-c25372e5d2bb"),
        ] {
            there.end_of(talk, id).await;
        }
        assert_eq!(server.requests().len(), 3, "each prompt was sent once");
        app.order(Order::Open {
            session: app.key(&log),
            folder: None,
            chat: None,
        });
        app.until("the draft behind it", |screen| {
            let talk = screen.talks.get(&log.session)?;
            (talk.draft == "And a draft behind it").then_some(())
        });
        assert_eq!(app.screen.problems, [""; 0]);
    }
}

/// Something doesn't work, so somebody forgets their computer and pairs with it again. That's as if
/// the phone had never known it.
#[tokio::test(flavor = "multi_thread")]
async fn a_computer_can_be_paired_again() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let talk = there.new_session(&server).await;
    there.ask(&talk, &prompt("Hello", &[say("One.")])).await;
    // How many connections from other devices there are.
    let connections = || {
        let log = server.log();
        let those = |what: &str| -> HashSet<String> {
            let lines = log.lines().filter(|line| line.contains(what));
            let numbers = lines.filter_map(|line| line.split("connection=").nth(1));
            let numbers = numbers.filter_map(|rest| rest.split_whitespace().next());
            numbers.map(str::to_owned).collect()
        };
        let connected = those("a device has connected");
        connected.difference(&those("a client has gone")).count()
    };
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.wait_for_words(&talk, "One.");
    for is_away in [false, true] {
        app.close(&talk);
        if is_away {
            line.set(Weather::Gone);
            line.cut();
            wait_until("no connection", || connections() == 0);
            // The phone has let go of the conversation by now, so this waits for the computer.
            for _ in 0..4 {
                let session = SessionKey::fresh(&app.screen.hosts[0].id);
                app.order(Order::Open {
                    session: session.clone(),
                    folder: None,
                    chat: None,
                });
                app.order(Order::Close { session });
            }
        }
        app.order(Order::Forget {
            host: app.screen.hosts[0].id.clone(),
        });
        app.until("no computer", |screen| {
            screen.hosts.is_empty().then_some(())
        });
        wait_until("the end of both connections", || connections() == 0);
        app.until_nothing_is_kept();

        line.set(Weather::Fine);
        app.screen = Screen::default();
        app.order(Order::Pair {
            address: line.address.to_string(),
            code: show_code(&server, Rights::Full).await,
        });
        app.until_paired();
        app.open(&talk);
        app.wait_for_words(&talk, "One.");
        // There's one for the screen, and one that listens.
        wait_until("both connections", || connections() >= 2);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(connections(), 2, "one from before is back");
    }
    let slowly = Step {
        pieces: 20,
        pause: 5,
        ..say("Each word comes once, whoever has listened before.")
    };
    there.ask(&talk, &prompt("Go on", &[slowly])).await;
    app.wait_for_words(&talk, "Each word comes once, whoever has listened before.");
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
        chat: None,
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

/// Somebody only wants to ask something. Later, it becomes work on a project.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_on_the_phone_needs_no_folder() {
    let (server, line) = server().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let host = app.until("a computer with chats", |screen| {
        let host = screen.hosts.first().filter(|host| host.has_chats)?;
        Some(host.id.clone())
    });
    app.order(Order::WorkIn {
        host: host.clone(),
        folder: String::new(),
        session: None,
    });
    let (session, folder) = app.until("a new chat", |screen| screen.begun.clone());
    assert_eq!(folder, "");
    let talk = Talk::named(session.session.rsplit('/').next().unwrap());
    app.order(Order::Open {
        session: session.clone(),
        folder: Some(folder),
        chat: None,
    });
    app.until("what it means", |screen| {
        let about = &screen.talks.get(&talk.session)?.about;
        let [note] = &about.notes[..] else {
            return None;
        };
        (about.title == "New chat" && !note.is_obstacle).then_some(())
    });
    // Nobody has trusted anything, and it still doesn't ask.
    let write = call("write", json!({ "path": "a.txt", "content": "x" }));
    let steps = [write, say("It's done.")];
    app.send(&talk, &prompt("Ask", &steps), When::Now);
    app.until("the end of its answer", |screen| {
        let mut rows = screen.talks[&talk.session].rows.iter();
        rows.find(|row| matches!(row.content, Content::Footer { .. }))
            .map(drop)
    });
    let row = app.until("it in the list", |screen| {
        let first = screen.list.sessions.first()?;
        (first.title == "Ask").then(|| first.clone())
    });
    assert_eq!(row.project.as_deref(), Some("Chat"));

    app.order(Order::Ask {
        fate: Fate::Delete,
        sessions: vec![session.clone()],
    });
    let before = app.until("the question", |screen| screen.before.clone());
    let goes = "What's in its folder goes with it: a.txt.";
    assert!(before.text.contains(goes), "{}", before.text);

    app.order(Order::WorkIn {
        host,
        folder: server.project().to_string_lossy().into_owned(),
        session: Some(session.clone()),
    });
    // Nobody has said anything about that folder.
    app.until("the question whether it's trusted", |screen| {
        let about = &screen.talks[&talk.session].about;
        let is_there = about.project.as_deref() == Some("project");
        let asks = about.notes.iter().any(|note| note.way == Way::Trust);
        (is_there && asks).then_some(())
    });
    app.order(Order::Trust {
        session,
        is_trusted: true,
    });
    app.until("trust", |screen| {
        let about = &screen.talks[&talk.session].about;
        (about.is_trusted == Some(true) && about.notes.is_empty()).then_some(())
    });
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
        chat: None,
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
    app.until("the device", |screen| {
        // Whoever only wants to ask something can do that, too.
        screen.hosts.first().filter(|it| it.has_chats).map(drop)
    });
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
        chat: None,
    });
    app.order(Order::Send {
        session: session.clone(),
        text: "A bad idea".into(),
        when: None,
    });
    app.until("that it waits", |screen| {
        (screen.list.sessions.first()?.state == State::Waits).then_some(())
    });
    app.wait_until_saved(|text| text.contains("A bad idea"));
    // After this, the phone doesn't know any more how far it got.
    app.restart();
    app.until("that it still waits", |screen| {
        let is_away = screen.hosts.first()?.connection == Connection::Away;
        (is_away && screen.list.sessions.first()?.state == State::Waits).then_some(())
    });
    app.order(Order::Delete {
        session,
        is_unsent: true,
    });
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

/// Their computer was away for weeks, so a phone only has what they've written for a session there. They
/// hear that this will be gone, and nothing else. When they tap on "Delete", the computer may be back.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_stays_if_only_its_draft_should_go() {
    let (server, line) = server().await;
    let talk = server.client().await.new_session(&server).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    app.order(Order::Write {
        session: app.key(&talk),
        text: "A bad idea".into(),
    });
    app.wait_until_saved(|text| text.contains("A bad idea"));
    let throw_away = Order::Delete {
        session: app.key(&talk),
        is_unsent: true,
    };
    app.order(throw_away.clone());
    let drafts = app.folder.path().join("app/drafts");
    wait_until("the end of the draft", || {
        fs::read_dir(&drafts).unwrap().count() == 0
    });
    assert_eq!(app.screen.problems, [""; 0]);
    // If the agent has got it by now, they have to know that.
    app.order(throw_away);
    app.until("a word about that", |screen| {
        screen.problems.first().map(drop)
    });
    app.send(&talk, &prompt("Go on", &[say("Still here.")]), When::Now);
    app.wait_for_words(&talk, "Still here.");
}

/// Somebody deletes a session at the computer while the user writes in it on the phone.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_was_written_for_a_deleted_session_can_go_to_another_one() {
    let (server, line) = server().await;
    let mut there = server.client().await;
    let (old, new) = (
        there.new_session(&server).await,
        there.new_session(&server).await,
    );
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&new);
    app.order(Order::Write {
        session: app.key(&new),
        text: "Look at this.".into(),
    });
    app.open(&old);
    app.attach(&old, "a.png", &picture(1));
    app.order(Order::Write {
        session: app.key(&old),
        text: "Half a thou".into(),
    });
    let delete = json!({ "channel": old.session });
    let delete = there.client.request::<Value>("disposeSession", delete);
    delete.await.unwrap();
    app.until("that it's gone", |screen| {
        screen.talks[&old.session].about.is_gone.then_some(())
    });
    app.close(&old);
    app.wait_until_saved(|text| text.contains("Half a thou"));

    // Also after a restart without a connection, there's a way to it.
    app.wait_for_file("app/devices", |text| !text.contains(&old.session));
    line.set(Weather::Gone);
    line.forget();
    app.restart();
    let found = |screen: &Screen| {
        let mut sessions = screen.list.sessions.iter();
        let is_it = |it: &&message::Session| it.key.session == old.session;
        sessions
            .find(is_it)
            .map(|it| (it.section, it.title.clone()))
    };
    let (section, title) = app.until("what isn't sent", found);
    assert_eq!(section, Section::Unsent);
    assert!(title.starts_with("Half a thou"), "{title}");
    line.set(Weather::Fine);
    app.until_there();
    app.open(&old);
    app.open(&new);
    app.order(Order::MoveDraft {
        from: app.key(&old),
        to: app.key(&new),
    });
    app.until("everything in one draft", |screen| {
        let talk = &screen.talks[&new.session];
        (talk.draft == "Half a thou" && talk.attached.len() == 1).then_some(())
    });
    app.until("an empty list of what isn't sent", |screen| {
        found(screen).is_none().then_some(())
    });
    app.wait_until_saved(|text| text.contains("Half a thou\\n\\nLook at this."));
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
    let show = |words: &str, is_archive| Order::List {
        search: words.into(),
        most: 50,
        is_archive,
        open_runs: Vec::new(),
        has_mentions: false,
        full: Vec::new(),
        open: Vec::new(),
    };
    app.order(archive(true));
    app.until("an empty list", |screen| {
        let list = &screen.list;
        (list.sessions.is_empty() && list.archived == 1).then_some(())
    });
    app.order(show("greet", false));
    first(&mut app, "the archived one", &|it| it.is_archived);
    app.order(show("", false));
    app.until("an empty list again", |screen| {
        screen.list.sessions.is_empty().then_some(())
    });
    app.order(show("", true));
    first(&mut app, "the archive", &|it| it.is_archived);
    app.order(archive(false));
    app.until("an empty archive", |screen| {
        let list = &screen.list;
        (list.sessions.is_empty() && list.archived == 0).then_some(())
    });
    app.order(show("", false));
    first(&mut app, "that it's back", &|it| !it.is_archived);

    app.order(Order::Write {
        session: session.clone(),
        text: "Not finished".into(),
    });
    app.wait_until_saved(|text| text.contains("Not finished"));
    app.order(Order::Delete {
        session,
        is_unsent: false,
    });
    app.until("that it's gone", |screen| {
        screen.list.sessions.is_empty().then_some(())
    });
    assert_eq!(there.list().await.len(), 0);
    let drafts = app.folder.path().join("app/drafts");
    assert_eq!(fs::read_dir(drafts).unwrap().count(), 0);
    assert_eq!(app.screen.problems, [""; 0]);
}

/// An automation that has something to say each time fills no list. The user sees what has come of the last
/// run, and what's new in the others.
#[tokio::test(flavor = "multi_thread")]
async fn the_runs_of_an_automation_are_one_row_on_the_phone() {
    let (server, line) = server().await;
    let add = |name: &str, prompt: &str| {
        let arguments = ["automation", "add", name, "--when", "every day at 9:00"];
        fine(server.sepulkit(&arguments).arg(prompt));
    };
    add("Build", &prompt("Build it", &[say("All tests pass.")]));
    add("Careful", &risky("a"));
    let mut app = App::paired(&server, &line, Rights::Full).await;
    let list = |app: &App, is_archive, runs: &[&message::Runs]| {
        app.order(Order::List {
            search: String::new(),
            most: 50,
            is_archive,
            open_runs: runs.iter().map(|runs| runs.key.clone()).collect(),
            has_mentions: false,
            full: Vec::new(),
            open: Vec::new(),
        });
    };
    // Two runs of an automation never go on at the same time.
    let mut talks = Vec::new();
    for count in 1..=3 {
        talks.insert(0, run(&server, "Build"));
        app.until("the end of a run", |screen| {
            let row = screen.list.sessions.first()?;
            let known = row.runs.as_ref().map_or(1, |runs| runs.new);
            (row.section == Section::New && known == count).then_some(())
        });
    }
    let asks = run(&server, "Careful");
    let rows = app.until("both rows", |screen| {
        let rows = &screen.list.sessions;
        let has_result =
            |it: &message::Session| it.section == Section::NeedsYou || it.result.is_some();
        (rows.len() == 2 && rows.iter().all(has_result)).then(|| rows.clone())
    });
    assert_eq!((&rows[0].key, &rows[0].runs), (&app.key(&asks), &None));
    let runs = rows[1].runs.clone().unwrap();
    let all: Vec<_> = talks.iter().map(|talk| talk.session.clone()).collect();
    assert_eq!((&runs.all, runs.new, runs.is_open), (&all, 3, false));
    assert_eq!((&*rows[1].title, &rows[1].key.session), ("Build", &all[0]));
    assert_eq!(rows[1].result.as_deref(), Some("All tests pass."));

    // The user has read this one, so the row leads to the next one.
    app.open(&talks[0]);
    app.wait_for_words(&talks[0], "All tests pass.");
    list(&app, false, &[&runs]);
    let shown = app.until("each run", |screen| {
        let rows = &screen.list.sessions[1..];
        let runs = rows.first()?.runs.as_ref()?;
        (runs.new == 2 && runs.is_open).then(|| rows.to_vec())
    });
    let keys: Vec<_> = shown.iter().map(|it| &*it.key.session).collect();
    assert_eq!(keys, [&*all[1], &*all[0], &*all[1], &*all[2]]);

    let host = app.screen.hosts[0].id.clone();
    let sessions = || runs.all.clone();
    app.order(Order::ReadAll {
        host: host.clone(),
        sessions: sessions(),
    });
    app.until("that all of them are read", |screen| {
        let row = screen.list.sessions.get(1)?;
        (row.section == Section::Rest && row.runs.as_ref()?.new == 0).then_some(())
    });
    let archive = |is_archived| Order::ArchiveAll {
        host: host.clone(),
        sessions: sessions(),
        is_archived,
    };
    app.order(archive(true));
    app.until("the one that asks alone", |screen| {
        (screen.list.sessions.len() == 1 && screen.list.archived == 3).then_some(())
    });
    list(&app, true, &[]);
    app.until("one row in the archive", |screen| {
        let rows = &screen.list.sessions;
        let of_runs = rows.iter().filter_map(|it| it.runs.as_ref());
        of_runs.map(|it| it.all.len()).eq([3]).then_some(())
    });
    app.order(archive(false));
    list(&app, false, &[]);
    app.until("that they're back", |screen| {
        (screen.list.sessions.len() == 2 && screen.list.archived == 0).then_some(())
    });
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

/// One of everything that somebody can do in a panel.
const KIT: &str = r##"
import {
  board, button, checkbox, column, drawing, extension, image, input, list, row, select, spacer, text,
} from "sepulkit";

const items = Array.from({ length: 500 }, (_, index) => index);
const bars = (width: number) =>
  drawing({
    width: 100,
    height: 20,
    label: `${width} %`,
    shapes: [{ kind: "rectangle", x: 0, y: 0, width, height: 20, fill: "accent" }],
  });

export default extension({
  name: "kit",
  description: "Has one of everything.",
  sessionState: {
    did: "nothing",
    loud: false,
    size: "small" as "small" | "large",
    name: "",
    at: [0, 0] as [number, number],
  },
  tools: {
    bars: { description: "Draws a bar.", run: () => ({ text: "Drawn.", view: bars(42) }) },
  },
  renderers: { shout: (code) => text(code.toUpperCase()) },
  commands: {
    greet: {
      title: "Greet somebody",
      run(name) {
        if (!name) throw new Error("Whom?");
        return `Hello, ${name}!`;
      },
    },
    wipe: { title: "Wipe it", confirm: "Everything?", run: () => "Gone." },
  },
  panels: {
    main: {
      title: "Kit",
      view: ({ sessionState: it }) =>
        column([
          text(`Last: ${it.did}.`),
          row([
            button({ id: "tap", label: "Tap", onClick: () => void (it.did = "a tap") }),
            spacer(),
            button({
              id: "clear",
              label: "Clear",
              confirm: "Forget all of it?",
              onClick: () => void (it.did = "nothing at all"),
            }),
          ]),
          checkbox({
            id: "loud",
            label: "Loud",
            checked: it.loud,
            onChange: (loud) => void (it.loud = loud),
          }),
          select({
            id: "size",
            label: "Size",
            value: it.size,
            choices: ["small", "large"],
            onChange: (size) => void (it.size = size),
          }),
          input({
            id: "name",
            label: "Name",
            value: it.name,
            onChange(name) {
              if (/\d/.test(name)) throw new Error("No digits, please.");
              it.name = name.toLowerCase();
            },
          }),
          input({ id: "note", label: "Note", onSubmit: (note) => void (it.did = note) }),
          board({
            id: "field",
            label: "Field",
            rows: 2,
            columns: 3,
            selected: it.at,
            onSelect: (row, column) => void (it.at = [row, column]),
            cell: (row, column) => row * 3 + column,
            onClick: (row, column) => void (it.did = `a tap on ${row}/${column}`),
            onRightClick: (row, column) => void (it.did = `${row}/${column} was held`),
          }),
          image({ data: "PICTURE", type: "image/png", label: "A dot", width: 40 }),
          bars(7),
          list({
            id: "items",
            items,
            key: (item) => item,
            row: (item) =>
              row([
                text(`Item ${item}`),
                button({ id: "drop", label: "Drop", onClick: () => void (it.did = `without ${item}`) }),
              ]),
            onSelect: (item) => void (it.did = `item ${item}`),
          }),
        ]),
      onKey: (key, { sessionState: it, cell }) =>
        void (it.did = `${key} at ${cell?.row}/${cell?.column}`),
    },
  },
});
"##;

fn dot() -> Vec<u8> {
    let mut content = std::io::Cursor::new(Vec::new());
    let dot = image::RgbImage::from_pixel(3, 2, image::Rgb([200, 20, 20]));
    dot.write_to(&mut content, image::ImageFormat::Png).unwrap();
    content.into_inner()
}

/// A server with that extension, and a session for the phone.
pub async fn server_with_kit() -> (Rig, Line, Follower, Talk) {
    let (server, line) = pair::server().await;
    let (server, mut there, talk) = start_on(server.and_extensions()).await;
    let source = KIT.replace("PICTURE", &BASE64_STANDARD.encode(dot()));
    server.file("kit.ts", &source);
    let steps = [publish("kit.ts"), say("It's live.")];
    there.ask(&talk, &prompt("Make a kit", &steps)).await;
    (server, line, there, talk)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_works_on_the_phone() {
    let (server, line, _there, talk) = server_with_kit().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let kit = app.open_panel(&talk, "Kit");
    app.wait_for_panel_words("Last: nothing.");
    assert_eq!(app.screen.panel.title, "Kit");
    let tap = |id: &str| Did::Tap { id: id.into() };
    app.does(&kit, tap("tap"));
    app.wait_for_panel_words("Last: a tap.");

    // What can't be undone needs a yes, and nothing happens without it.
    app.does(&kit, tap("clear"));
    let asks = |panel: &message::Panel| panel.question.is_some();
    app.wait_for_panel("a question", asks);
    let first = app.screen.panel.question.clone().unwrap();
    assert!(first.text.contains("Forget all of it?"), "{}", first.text);
    let answer = |number, is_yes| Did::Answer { number, is_yes };
    app.does(&kit, answer(first.number, false));
    app.wait_for_panel("no question", |panel| !asks(panel));
    app.does(&kit, tap("clear"));
    app.wait_for_panel("a question", asks);
    // A second tap still means the last one.
    let second = app.screen.panel.question.clone().unwrap();
    app.does(&kit, answer(first.number, true));
    app.does(
        &kit,
        Did::Cell {
            board: "field".into(),
            row: 0,
            column: 0,
            is_long: false,
        },
    );
    app.wait_for_panel_words("Last: a tap on 0/0.");
    assert_eq!(app.screen.panel.question.as_ref(), Some(&second));
    app.does(&kit, answer(second.number, true));
    app.wait_for_panel_words("Last: nothing at all.");

    // The user sees at once what they've chosen.
    app.does(
        &kit,
        Did::Check {
            id: "loud".into(),
            is_checked: true,
        },
    );
    app.does(
        &kit,
        Did::Choose {
            id: "size".into(),
            value: "large".into(),
        },
    );
    app.wait_for_panel("both", |panel| {
        let mut all = nodes(panel);
        let is_loud = all.any(|node| {
            matches!(
                node,
                Node::Checkbox {
                    is_checked: true,
                    ..
                }
            )
        });
        let is_large = |node: &Node| matches!(node, Node::Select { value, .. } if value == "large");
        is_loud && nodes(panel).any(is_large)
    });

    // Long lists come piece by piece.
    let missing = |panel: &message::Panel| match panel.rows.as_deref() {
        Some([Piece::Rows { rows }, Piece::Missing { count }]) => (rows.len(), *count),
        other => panic!("{other:?}"),
    };
    let (first, rest) = missing(&app.screen.panel);
    assert_eq!(rest, 400);
    let top = first - 100;
    let see = |first: usize| Did::See {
        first,
        last: first + 12,
        is_moved: true,
    };
    app.does(&kit, see(top + 300));
    app.wait_for_panel_words("Item 312");
    app.does(
        &kit,
        Did::Select {
            list: "items".into(),
            key: "305".into(),
        },
    );
    app.wait_for_panel_words("Last: item 305.");
    app.does(&kit, tap("items/306/drop"));
    app.wait_for_panel_words("Last: without 306.");

    let cell = |is_long| Did::Cell {
        board: "field".into(),
        row: 1,
        column: 2,
        is_long,
    };
    app.does(&kit, cell(false));
    app.wait_for_panel_words("Last: a tap on 1/2.");
    app.does(&kit, cell(true));
    app.wait_for_panel_words("Last: 1/2 was held.");
    // A phone has no keys, until somebody wants some.
    assert!(app.screen.panel.hears_keys);
    app.does(&kit, Did::Key { key: "7".into() });
    app.wait_for_panel_words("Last: 7 at 1/2.");
    app.does(
        &kit,
        Did::Key {
            key: "Enter".into(),
        },
    );
    app.wait_for_panel_words("Last: a tap on 1/2.");

    let image = nodes(&app.screen.panel).find_map(|node| match node {
        Node::Picture { image } => Some(image.clone()),
        _ => None,
    });
    let image = image.unwrap();
    assert_eq!((image.name.as_str(), image.size), ("A dot", Some((40, 27))));
    assert_eq!(app.image(&talk, &image.id, None).unwrap(), dot());
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Writes down all keys.
const PIANO: &str = r#"
import { extension, text } from "sepulkit";

export default extension({
  name: "piano",
  description: "Knows what was played.",
  sessionState: { played: "" },
  panels: {
    main: {
      title: "Piano",
      view: ({ sessionState: it }) => text(`Played: ${it.played}.`),
      onKey: (key, { sessionState: it }) => void (it.played += key),
    },
  },
});
"#;

/// Nothing overtakes what somebody has done in a panel before it, however fast they are. That also goes for
/// what has to wait: until the panel is open on the computer, or until there's a connection again.
#[tokio::test(flavor = "multi_thread")]
async fn what_somebody_does_in_a_panel_arrives_in_order() {
    let (server, line) = pair::server().await;
    let (server, mut there, talk) = start_on(server.and_extensions()).await;
    server.file("piano.ts", PIANO);
    let steps = [publish("piano.ts"), say("It's live.")];
    there.ask(&talk, &prompt("Make a piano", &steps)).await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let piano = app.open_panel(&talk, "Piano");
    app.wait_for_panel_words("Played: .");
    let mut played = String::new();
    // More than 20 at once would be lost, and those before may still be on their way.
    let mut play = |app: &App, keys: &str| {
        for key in keys.chars() {
            app.does(&piano, Did::Key { key: key.into() });
        }
        played += keys;
        format!("Played: {played}.")
    };
    app.order(Order::ClosePanel {
        panel: piano.clone(),
    });
    app.order(Order::OpenPanel {
        panel: piano.clone(),
    });
    let expected = play(&app, "abcdefghij");
    app.wait_for_panel_words(&expected);
    let expected = play(&app, "klmnopqrst");
    app.wait_for_panel_words(&expected);

    line.set(Weather::Gone);
    line.cut();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    let expected = play(&app, "0123456789");
    line.set(Weather::Fine);
    app.wait_for_panel_words(&expected);
    assert_eq!(app.screen.problems, [""; 0]);
}
/// Nobody has to wait for an extension while they write, and what they have written stays.
#[tokio::test(flavor = "multi_thread")]
async fn whatever_was_written_into_a_panel_stays_there() {
    let (server, line, _there, talk) = server_with_kit().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let kit = app.open_panel(&talk, "Kit");
    app.wait_for_panel_words("Last: nothing.");
    let write = |id: &str, text: &str, number: u32| Did::Write {
        id: id.into(),
        text: text.into(),
        number,
    };
    let field = |panel: &message::Panel, id: &str| panel.fields.get(id).cloned();
    let name = |panel: &message::Panel| field(panel, "name").unwrap();
    assert_eq!((name(&app.screen.panel).text.as_str()), "");

    // The extension makes something else of it.
    app.does(&kit, write("name", "A", 1));
    app.does(&kit, write("name", "Ad", 2));
    app.does(&kit, write("name", "Ada", 3));
    app.wait_for_panel("the new text", |panel| name(panel).text == "ada");
    let first = name(&app.screen.panel);
    assert_eq!(first.seen, 3);

    // It doesn't want this one, but the user does.
    app.does(&kit, write("name", "ada1", 4));
    app.wait_for_panel("a refusal", |panel| panel.failed.is_some());
    let failed = app.screen.panel.failed.clone().unwrap();
    assert!(failed.contains("No digits, please."), "{failed}");
    let refused = name(&app.screen.panel);
    assert_eq!(
        (refused.text.as_str(), refused.version),
        ("ada1", first.version)
    );

    // This one isn't sent before the user is done.
    app.does(&kit, write("note", "Half a no", 5));
    app.wait_until_state(|text| text.contains("Half a no") && text.contains("ada1"));
    app.restart();
    app.until_there();
    app.open(&talk);
    app.open_panel(&talk, "Kit");
    app.wait_for_panel("both texts", |panel| {
        let text = |id: &str| field(panel, id).map(|field| field.text);
        text("name").as_deref() == Some("ada1") && text("note").as_deref() == Some("Half a no")
    });
    app.does(&kit, write("name", "bob", 1));
    app.wait_for_panel("nothing wrong", |panel| panel.failed.is_none());
    let done = Did::Submit {
        id: "note".into(),
        text: "a note".into(),
        number: 2,
    };
    app.does(&kit, done);
    app.wait_for_panel_words("Last: a note.");
    // Whoever writes another one starts with an empty field.
    app.wait_for_panel("a selected text", |panel| {
        field(panel, "note").unwrap().is_selected
    });
    app.wait_until_state(|text| !text.contains("a note") && !text.contains("ada1"));

    // Without a connection, it waits. It counts once.
    line.set(Weather::Gone);
    line.forget();
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.does(&kit, Did::Tap { id: "tap".into() });
    app.wait_for_panel("a sign that it takes long", |panel| {
        let mut all = nodes(panel).filter_map(|node| find(node, "tap"));
        all.any(|node| matches!(node, Node::Button { is_busy: true, .. }))
    });
    line.set(Weather::Fine);
    app.wait_for_panel_words("Last: a tap.");
    app.order(Order::ClosePanel { panel: kit });
    assert_eq!(app.screen.problems, [""; 0]);
}

/// Blocks of code, and what a tool has for the user.
#[tokio::test(flavor = "multi_thread")]
async fn extensions_draw_in_conversations_on_the_phone() {
    let (server, line, mut there, talk) = server_with_kit().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let show = json!({ "extension": "kit", "panel": "main" });
    let steps = [
        ext("kit.bars", json!({})),
        ext("sepulkit.show", show),
        say("Listen:\n\n```shout\nhey you\n```\n"),
    ];
    there.ask(&talk, &prompt("Draw", &steps)).await;
    app.wait_for_words(&talk, "HEY YOU");
    app.wait_for_words(&talk, "42 %");
    let (panel, title) = app.until("the panel", |screen| screen.suggested.clone());
    assert_eq!((panel.panel.as_str(), title.as_str()), ("main", "Kit"));

    // It can be wrong, so there's a way to what the model has written.
    let rows = &app.screen.talks[&talk.session].rows;
    let head = rows.iter().find_map(|row| match &row.content {
        Content::Extension {
            name,
            shows_code: Some(false),
        } => Some((row.id, name.clone())),
        _ => None,
    });
    let (head, name) = head.unwrap();
    assert_eq!(name, "kit");
    app.toggle(&talk, head);
    app.wait_for_words(&talk, "hey you");
    assert!(!app.words(&talk).contains("HEY YOU"));

    // Whoever may only watch can't let an extension work. What a tool has made is there.
    let mut watching = App::paired(&server, &line, Rights::ViewOnly).await;
    watching.open(&talk);
    watching.wait_for_words(&talk, "42 %");
    watching.wait_for_words(&talk, "hey you");
    assert_eq!(watching.screen.panels, []);
}

/// As in the window, it isn't for the agent.
#[tokio::test(flavor = "multi_thread")]
async fn commands_of_extensions_work_on_the_phone() {
    let (server, line, _there, talk) = server_with_kit().await;
    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.open(&talk);
    let commands = app.until("the commands", |screen| {
        (!screen.commands.is_empty()).then(|| screen.commands.clone())
    });
    let names: Vec<_> = commands.iter().map(|command| &*command.name).collect();
    assert_eq!(names, ["kit.greet", "kit.wipe"]);
    let asked = server.requests().len();
    app.send(&talk, "/kit.greet Ada", When::Now);
    let said = app.until("an answer", |screen| screen.said.first().cloned());
    assert_eq!(said, "Hello, Ada!");

    let mut last = 0;
    for is_yes in [false, true] {
        app.screen.asked = None;
        app.send(&talk, "/kit.wipe", When::Now);
        let (number, question) = app.until("a question", |screen| screen.asked.clone());
        assert!(question.contains("Everything?"), "{question}");
        assert!(number > last, "a second tap could still mean the last one");
        last = number;
        app.order(Order::Confirm { number, is_yes });
    }
    app.until("its end", |screen| {
        (screen.said == ["Hello, Ada!", "Gone."]).then_some(())
    });

    // Android can end the app while somebody thinks about a question.
    app.screen.asked = None;
    app.send(&talk, "/kit.wipe  now", When::Now);
    app.until("a question", |screen| screen.asked.clone());
    app.wait_until_saved(|text| text.contains("/kit.wipe  now"));
    // It often starts again in a pocket, and then nobody can hear anything.
    app.restart_in_the_pocket();
    app.order(Order::Listen { always: true });
    app.until("the one that listens", |screen| {
        (screen.hosts.first()?.alerts == Alerts::On).then_some(())
    });
    app.restart();
    app.until_there();
    assert_eq!(app.screen.problems, [""; 0]);
    app.open(&talk);
    let reason = app.until("a word about it", |screen| screen.problems.first().cloned());
    assert!(reason.contains("/kit.wipe  now"), "{reason}");
    app.screen.problems.clear();
    app.until("the commands again", |screen| {
        (!screen.commands.is_empty()).then_some(())
    });

    // What didn't work can be tried again.
    let is_back =
        |screen: &Screen, text: &str| (screen.talks[&talk.session].draft == text).then_some(());
    app.until("its text", |screen| is_back(screen, "/kit.wipe  now"));
    app.send(&talk, "/kit.greet", When::Now);
    app.until("the text", |screen| is_back(screen, "/kit.greet"));
    let problem = app.until("the reason", |screen| screen.problems.last().cloned());
    assert!(problem.contains("Whom?"), "{problem}");

    // It never happens later. Nobody knows yet that the connection is dead, and after the first one, the phone
    // has just heard of it.
    line.set(Weather::Gone);
    line.forget();
    for text in ["/kit.greet Bob", "/kit.greet Cleo"] {
        app.screen.problems.clear();
        app.send(&talk, text, When::Now);
        app.until("the text", |screen| is_back(screen, text));
        app.until("the reason", |screen| screen.problems.first().map(drop));
    }
    app.until("the end of the connection", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    line.set(Weather::Fine);
    app.until_there();
    app.screen.said.clear();
    app.send(&talk, "/kit.greet Dora", When::Now);
    app.until("an answer", |screen| screen.said.first().cloned());
    assert_eq!(app.screen.said, ["Hello, Dora!"]);
    assert_eq!(
        server.requests().len(),
        asked,
        "the agent hears nothing of it"
    );

    // Everything else is for the agent.
    let unknown = prompt("/kit.gone", &[say("I don't know that.")]);
    app.send(&talk, &unknown, When::Now);
    app.wait_for_words(&talk, "I don't know that.");
}

impl App {
    /// The user pairs another computer with their phone.
    async fn pair_with(&mut self, server: &Rig, line: &Line, rights: Rights) {
        self.screen.pairing = None;
        self.order(Order::Pair {
            address: line.address.to_string(),
            code: show_code(server, rights).await,
        });
        let count = self.screen.hosts.len() + 1;
        self.until("another computer", |screen| {
            let there = screen.hosts.iter();
            let there = there.filter(|host| host.connection == Connection::There);
            (there.count() == count).then_some(())
        });
    }

    fn look_for(&self, words: &str) {
        self.order(Order::List {
            open: Vec::new(),
            search: words.into(),
            most: 50,
            is_archive: false,
            open_runs: Vec::new(),
            has_mentions: true,
            full: Vec::new(),
        });
    }

    /// Waits until the list has these: the titles of sessions, and the title of each part of what was said
    /// with what's in there.
    fn until_found(&mut self, titles: &[&str], expected: &[(&str, &[&str])]) {
        self.until(&format!("{titles:?} {expected:?}"), |screen| {
            let list = &screen.list;
            let found = list.sessions.iter().map(|session| &*session.title);
            let is_it = |(part, (title, texts)): (&message::Mentions, &(&str, &[&str]))| {
                let found = part.all.iter().map(|it| it.text.text.as_str());
                part.title == *title && found.eq(texts.iter().copied())
            };
            let mut parts = list.mentions.iter().zip(expected);
            let is_right = list.mentions.len() == expected.len() && parts.all(is_it);
            (found.eq(titles.iter().copied()) && is_right).then_some(())
        });
    }

    /// Taps on what somebody has said.
    fn go_to(&mut self, part: usize, number: usize) -> message::Mention {
        let found = self.screen.list.mentions[part].all[number].clone();
        let session = found.session.clone();
        self.order(Order::GoTo {
            session: session.clone(),
            spot: found.spot.clone(),
        });
        self.is_at_list = false;
        self.order(Order::At {
            rows: Vec::new(),
            session: Some(session.clone()),
        });
        self.order(Order::Open {
            session,
            folder: None,
            chat: found.spot.chat.clone(),
        });
        found
    }

    /// Waits until the conversation is at the place of something that was found. Returns what's there, and what's
    /// marked in it.
    fn until_found_in(&mut self, session: &str) -> (String, Vec<String>) {
        self.until("the place", |screen| {
            let talk = screen.talks.get(session)?;
            let place = talk.place.filter(|place| place.is_found)?;
            let row = talk.rows.iter().find(|row| row.id == place.row)?;
            let (Content::Prompt { text, .. } | Content::Text { text, .. }) = &row.content else {
                panic!("{row:?}");
            };
            let (styles, _) = text.styles.as_chunks::<3>();
            let marks = styles.iter().filter(|[.., look]| *look == looks::FOUND);
            let units: Vec<u16> = text.text.encode_utf16().collect();
            let marks = marks.map(|[start, end, _]| {
                String::from_utf16(&units[*start as usize..*end as usize]).unwrap()
            });
            Some((text.text.clone(), marks.collect()))
        })
    }
}

/// The user looks for something that was said, and doesn't know on which computer.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_said_is_found_on_all_computers() {
    let (one, line) = server().await;
    let (two, second_line) = server().await;
    let mut there = one.client().await;
    let long = there.new_session(&one).await;
    there.ask(&long, "Oysters").await;
    there.ask(&long, "🎉 Where's the pearl?").await;
    // More than the phone gets at first, and more than comes at once after that.
    for number in 0..40 {
        there.ask(&long, &format!("Go on with {number}")).await;
    }
    let titled = there.new_session(&one).await;
    there.ask(&titled, "Sell the pearl").await;
    let mut there = two.client().await;
    let other = there.new_session(&two).await;
    there.ask(&other, "Clams").await;
    // Only the model can read this. Otherwise, the user would have said it, too.
    let answer = prompt("Open them", &[say("One has a pearl.")]);
    let answer = answer.replace("pearl", "\\u0070earl");
    there.ask(&other, &answer).await;

    let mut app = App::paired(&one, &line, Rights::Full).await;
    app.pair_with(&two, &second_line, Rights::ViewOnly).await;
    app.look_for("pearl");
    let prompts = ("In your prompts", &["🎉 Where's the pearl?"][..]);
    app.until_found(
        &["Sell the pearl"],
        &[prompts, ("In answers", &["One has a pearl."])],
    );
    let names: Vec<_> = app
        .screen
        .hosts
        .iter()
        .map(|host| host.name.clone())
        .collect();
    let places = app.screen.list.mentions.iter().map(|part| &part.all[0]);
    let places: Vec<_> = places.map(|it| (&*it.title, it.place.clone())).collect();
    assert_eq!(
        places,
        [("Oysters", names[0].clone()), ("Clams", names[1].clone())]
    );
    assert_eq!(app.screen.list.gaps, [""; 0]);

    // It's far above what the conversation shows at first.
    let found = app.go_to(0, 0);
    assert_eq!((&found.session, &found.spot.chat), (&app.key(&long), &None));
    let (text, marks) = app.until_found_in(&long.session);
    assert!(text.starts_with("🎉 Where's the pearl?"), "{text}");
    assert_eq!(marks, ["pearl"]);
    app.go_to(1, 0);
    let (text, marks) = app.until_found_in(&other.session);
    assert_eq!(
        (&*text, &marks[..]),
        ("One has a pearl.", &["pearl".to_owned()][..])
    );

    // One of them doesn't answer, and nobody waits for it. What it has comes below the rest.
    second_line.set(Weather::Gone);
    app.look_for("the pearl");
    app.until_found(&["Sell the pearl"], &[prompts]);
    let gap = format!("Still looking on {}…", names[1]);
    app.until("a word about it", |screen| {
        (screen.list.gaps == [gap.as_str()]).then_some(())
    });
    // Each word can be a part of a longer one.
    app.look_for("one pearl");
    app.until_found(&[], &[]);
    second_line.set(Weather::Fine);
    app.until_found(&[], &[("In answers", &["One has a pearl."])]);
    app.until("everything", |screen| {
        screen.list.gaps.is_empty().then_some(())
    });

    // The phone still knows the titles of one that's away, but not what was said there.
    line.set(Weather::Gone);
    line.forget();
    app.until("that it's away", |screen| {
        (screen.hosts[0].connection != Connection::There).then_some(())
    });
    app.look_for("pearl");
    app.until_found(
        &["Sell the pearl"],
        &[("In answers", &["One has a pearl."])],
    );
    let gap = format!(
        "What was said on {} is missing, because there's no connection to it.",
        names[0]
    );
    app.until("whose words are missing", |screen| {
        (screen.list.gaps == [gap.as_str()]).then_some(())
    });
    line.set(Weather::Fine);
    app.until_found(
        &["Sell the pearl"],
        &[prompts, ("In answers", &["One has a pearl."])],
    );
    app.look_for("");
    app.until("the usual list", |screen| {
        let list = &screen.list;
        (list.mentions.is_empty() && list.gaps.is_empty() && list.sessions.len() == 3).then_some(())
    });
    app.until_it_rests("nobody looks for anything");
}

/// Nobody has opened this session before, so it also gets imported for it.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_sub_agent_has_said_can_be_read_on_the_phone() {
    let copilot = Copilot::new();
    let server = Rig::with_copilot(copilot.home());
    let line = pair::only_way_to(&server, json!({ ONLY_WHEN_OPENED: false })).await;
    let mut log = new_log(&copilot, &server, 1);
    ask_an_agent(&mut log);
    let talk = talk_of(&log);
    server.start_host();

    let mut app = App::paired(&server, &line, Rights::Full).await;
    app.look_for("I'll look");
    let said = "Sub-agent: I'll look.";
    app.until_found(&[], &[("In answers", &[said])]);
    app.go_to(0, 0);
    let (text, marks) = app.until_found_in(&talk.session);
    assert_eq!(text, "I'll look.");
    assert_eq!(marks, ["I'll", "look"]);
    let branch = |screen: &Screen| screen.talks[&talk.session].about.branch.clone();
    app.until("what it is", |screen| {
        (branch(screen)? == "A sub-agent has done this: The one who looks").then_some(())
    });

    // From there, it goes to the conversation that it belongs to, and back to the same place.
    app.open(&talk);
    app.wait_for_words(&talk, "They see.");
    app.until("the conversation with the agent", |screen| {
        branch(screen).is_none().then_some(())
    });
    assert!(!app.words(&talk).contains("I'll look."));
    app.go_to(0, 0);
    app.until("the sub-agent again", |screen| branch(screen));

    // Nothing there says what's new in the other one.
    let mut there = server.client().await;
    there.open(&talk, None).await;
    there.ask(&talk, &prompt("Say it", &[say("One.")])).await;
    app.until("the answer", |screen| screen.rings.first().map(drop));
    app.open(&talk);
    app.until("no notification", |screen| {
        screen.notices.is_empty().then_some(())
    });
    assert_eq!(app.screen.problems, [""; 0]);
}
