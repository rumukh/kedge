//! What the two halves of the app say to each other, with one example of everything.
//!
//! The examples are in a file that the tests of the Kotlin half read, too. Each half has to
//! understand all of them and to write them in the same way. So neither can change alone. After a
//! change, run this with `SEPULKIT_WRITE_EXAMPLES=1`, and then change `Messages.kt`.

use std::{collections::BTreeSet, fs, path::Path};

use sepulkit_desktop::{
    key::{HostId, SessionKey},
    notice,
    work::When,
};
use sepulkit_link::{remote::invitation::Invitation, versions::Decision};
use sepulkit_mobile::{
    message::{
        Alerts, Attached, Change, Choice, Connection, Context, Folder, Folders, Host, List, Model,
        Need, Note, Notice, NoticeKind, Order, Page, Pairing, Picture, Place, Ready, Section, Seen,
        Session, Show, State, Talk, Waiting, Way, WayOut,
    },
    pictures::Image,
    rows::{
        Column, Content, DiffLine, Doing, End, Forward, Known, Link, Nested, Row, Sign, Status,
        Text, Tool,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

const FILE: &str = "../../android/app/src/test/resources/messages.json";

fn host() -> HostId {
    serde_json::from_value(json!("3k9q-example")).unwrap()
}

fn session() -> SessionKey {
    SessionKey::new(&host(), "ahp-session:/example")
}

fn choice() -> Choice {
    Choice {
        model: "example-large".into(),
        level: some("high"),
        context: some("long"),
    }
}

fn folder(name: &str) -> Folder {
    Folder {
        path: format!("/srv/{name}/"),
        name: name.into(),
        shown: format!("/srv/{name}"),
    }
}

/// What the camera sees on the screen of a computer.
fn invitation() -> Invitation {
    let addresses = ["192.0.2.7", "server.example:4750"].map(|it| it.parse().unwrap());
    Invitation::new("K7QF-3M9T-XW2B-8HNJ".parse().unwrap(), addresses)
}

fn some(text: &str) -> Option<String> {
    Some(text.into())
}

fn orders() -> Vec<Order> {
    let session = session();
    vec![
        Order::Look { is_visible: true },
        Order::Touched,
        Order::Listen { always: true },
        Order::Check,
        Order::PutAway {
            session: session.clone(),
        },
        Order::NetworkChanged,
        Order::Pair {
            address: "server.example:4750".into(),
            code: "abcd-efgh".into(),
        },
        Order::PairWith {
            invitation: invitation().to_string(),
        },
        Order::Forget { host: host() },
        Order::Rename {
            host: host(),
            name: "Server".into(),
        },
        Order::Settle {
            host: host(),
            way: notice::Way::SignIn { plain_text: None },
        },
        Order::Retitle {
            session: session.clone(),
            title: "Another title".into(),
        },
        Order::Archive {
            session: session.clone(),
            is_archived: true,
        },
        Order::MarkRead {
            session: session.clone(),
            is_read: false,
        },
        Order::Delete {
            session: session.clone(),
        },
        Order::List {
            search: "two words".into(),
            most: 50,
        },
        Order::LookInto {
            host: host(),
            folder: None,
        },
        Order::LookInto {
            host: host(),
            folder: some("/srv/"),
        },
        Order::WorkIn {
            host: host(),
            folder: "/srv/site".into(),
            session: None,
        },
        Order::WorkIn {
            host: host(),
            folder: "/srv/site".into(),
            session: Some(session.clone()),
        },
        Order::Open {
            session: session.clone(),
            folder: None,
        },
        Order::Open {
            session: session.clone(),
            folder: some("/srv/site"),
        },
        Order::Close {
            session: session.clone(),
        },
        Order::See {
            session: session.clone(),
            first: 3,
            last: 9,
            share: 0.25,
            is_end: false,
            is_moved: true,
        },
        Order::Toggle {
            session: session.clone(),
            row: 4,
        },
        Order::TryAgain {
            session: session.clone(),
            row: 4,
        },
        Order::Watch {
            session: session.clone(),
            question: 9,
            buttons: Some((16.0, 480.5)),
            rows: vec![Seen {
                row: 8,
                height: 40.0,
                space: 4.0,
                start: 0.0,
                end: 40.0,
            }],
            is_watched: true,
        },
        Order::Watch {
            session: session.clone(),
            question: 9,
            buttons: None,
            rows: Vec::new(),
            is_watched: false,
        },
        Order::Answer {
            session: session.clone(),
            question: 9,
            ticket: 2,
            allow: true,
        },
        Order::Stop {
            session: session.clone(),
        },
        Order::Resume {
            session: session.clone(),
            turn: "turn-1".into(),
        },
        Order::Trust {
            session: session.clone(),
            is_trusted: true,
        },
        Order::UseModel {
            session: session.clone(),
            choice: choice(),
        },
        Order::UseModel {
            session: session.clone(),
            choice: Choice {
                level: None,
                context: None,
                ..choice()
            },
        },
        Order::HideNote {
            session: session.clone(),
            text: "An image is missing.".into(),
        },
        Order::Again {
            session: session.clone(),
        },
        Order::LoadImage {
            session: session.clone(),
            image: "ab12".into(),
            most: Some(512),
        },
        Order::LoadImage {
            session: session.clone(),
            image: "ab12".into(),
            most: None,
        },
        Order::Attach {
            session: session.clone(),
            file: "/data/new/1.jpg".into(),
            name: some("holiday.jpg"),
            media_type: "image/jpeg".into(),
            width: 2048,
            height: 1536,
        },
        Order::Attach {
            session: session.clone(),
            file: "/data/new/2.png".into(),
            name: None,
            media_type: "image/png".into(),
            width: 40,
            height: 30,
        },
        Order::Detach {
            session: session.clone(),
            image: "cd34".into(),
        },
        Order::Write {
            session: session.clone(),
            text: "Half a thou".into(),
        },
        Order::Send {
            session: session.clone(),
            text: "Hello 🎉".into(),
            when: When::Now,
        },
        Order::Send {
            session: session.clone(),
            text: "And then?".into(),
            when: When::Later,
        },
        Order::TakeBack {
            session,
            prompt: "prompt-1".into(),
        },
    ]
}

/// Which kind of an order this is. If there's a new one, this doesn't compile until it has an
/// example, too.
fn kind_of_order(order: &Order) -> usize {
    match order {
        Order::Look { .. } => 0,
        Order::NetworkChanged => 1,
        Order::Pair { .. } => 2,
        Order::Forget { .. } => 3,
        Order::Rename { .. } => 4,
        Order::List { .. } => 5,
        Order::Open { .. } => 6,
        Order::Close { .. } => 7,
        Order::See { .. } => 8,
        Order::Toggle { .. } => 9,
        Order::TryAgain { .. } => 10,
        Order::Watch { .. } => 11,
        Order::Answer { .. } => 12,
        Order::Stop { .. } => 13,
        Order::Resume { .. } => 14,
        Order::Write { .. } => 15,
        Order::Send { .. } => 16,
        Order::TakeBack { .. } => 17,
        Order::Touched => 18,
        Order::Listen { .. } => 19,
        Order::Check => 20,
        Order::PutAway { .. } => 21,
        Order::LookInto { .. } => 22,
        Order::WorkIn { .. } => 23,
        Order::Trust { .. } => 24,
        Order::UseModel { .. } => 25,
        Order::HideNote { .. } => 26,
        Order::Again { .. } => 27,
        Order::LoadImage { .. } => 28,
        Order::Attach { .. } => 29,
        Order::Detach { .. } => 30,
        Order::PairWith { .. } => 31,
        Order::Settle { .. } => 32,
        Order::Retitle { .. } => 33,
        Order::Archive { .. } => 34,
        Order::MarkRead { .. } => 35,
        Order::Delete { .. } => 36,
    }
}

fn needs() -> [Need; 3] {
    let sign_in = |plain_text| notice::Way::SignIn { plain_text };
    let decide = |decision| notice::Way::Decide {
        id: Uuid::nil(),
        decision,
    };
    let all = [
        sign_in(None),
        sign_in(Some(false)),
        sign_in(Some(true)),
        notice::Way::SignOut,
        decide(Decision::CallOff),
        decide(Decision::Interrupt),
        decide(Decision::Wait),
    ];
    let need = |title: &str, ways: &[notice::Way]| Need {
        title: title.into(),
        text: "It says why.".into(),
        is_urgent: !ways.is_empty(),
        code: None,
        page: None,
        ways: ways
            .iter()
            .map(|way| WayOut {
                label: way.label().into(),
                way: *way,
            })
            .collect(),
    };
    [
        need("Server is almost ready", &[]),
        need("Everything that somebody can do", &all),
        Need {
            code: some("ABCD-1234"),
            page: Some(Page {
                address: "https://example.com/device".into(),
                name: "example.com".into(),
            }),
            ..need("Enter this code", &[notice::Way::SignOut])
        },
    ]
}

fn shows() -> Vec<Show> {
    let session = session();
    let connections = [
        (Connection::Connecting, Alerts::Looking),
        (Connection::There, Alerts::On),
        (Connection::There, Alerts::TooOld),
        (Connection::Away, Alerts::Away),
        (Connection::Away, Alerts::Off),
        (Connection::LockedOut, Alerts::LockedOut),
    ];
    let mut needs = needs().into_iter();
    let hosts = connections.map(|(connection, alerts)| Host {
        id: host(),
        name: "Server".into(),
        address: some("server.example:4750"),
        can_change: true,
        connection,
        problem: (connection == Connection::Away).then(|| "Nobody answers.".into()),
        seen: Some(1_798_500_000_000),
        version: some("0.3.0"),
        alerts,
        need: needs.next(),
    });
    let states = [
        (Section::Unsent, State::Draft),
        (Section::Unsent, State::Waits),
        (Section::NeedsYou, State::Asks),
        (Section::Working, State::Works),
        (Section::NeedsYou, State::Failed),
        (Section::New, State::New),
        (Section::Rest, State::Quiet),
        (Section::Rest, State::Damaged),
    ];
    let sessions = states.map(|(section, state)| Session {
        key: session.clone(),
        title: "Fix the build".into(),
        section,
        state,
        project: some("example"),
        place: "Server".into(),
        is_there: true,
        activity: some("Running cargo test"),
        unsent: 1,
        is_read: state != State::New,
        is_archived: state == State::Quiet,
        changed: 1_798_500_000_000,
        started: 1_798_400_000_000,
        damage: (state == State::Damaged).then(|| "The file is damaged.".into()),
    });
    let ways = [
        Way::None,
        Way::Trust,
        Way::Model,
        Way::Folder,
        Way::Again,
        Way::Hide,
    ];
    let note = |way: Way| Note {
        text: "The folder isn't trusted.".into(),
        is_obstacle: way == Way::Trust,
        way,
    };
    let talk = Talk {
        title: "Fix the build".into(),
        project: some("example"),
        place: "Server".into(),
        folder: some("/home/example/code"),
        is_trusted: Some(true),
        is_new: true,
        is_archived: true,
        model: some("Example Large, high"),
        choice: Some(choice()),
        price: some("Another level costs about 2 credits."),
        turn: some("turn-1"),
        is_asking: true,
        is_stopping: false,
        is_there: true,
        only_watched: some("This phone may only watch."),
        trouble: some("The session can't be shown."),
        is_gone: false,
        is_coming: true,
        notes: ways.map(note).into(),
        waiting: vec![Waiting {
            pictures: 2,
            id: "prompt-1".into(),
            line: "And then?".into(),
            when: When::Later,
            is_there: false,
            problem: some("Nobody answers."),
        }],
    };
    let rows = contents()
        .into_iter()
        .enumerate()
        .map(|(index, content)| Row {
            id: index as u32,
            gap: (index % 6) as u8,
            level: (index % 2) as u8,
            is_asked: index % 3 == 0,
            content,
        });
    let readies = [Ready::Unseen, Ready::Soon, Ready::Now { ticket: 2 }];
    let readies = readies.map(|ready| Show::Ready {
        session: session.clone(),
        question: 9,
        ready,
    });
    let notices = [NoticeKind::Asks, NoticeKind::Failed, NoticeKind::Done];
    let notices = notices.map(|kind| Show::Notice {
        notice: Notice {
            session: session.clone(),
            kind,
            title: "Fix the build".into(),
            place: "Server".into(),
            text: "Needs your answer: Run cargo test".into(),
            at: 1_798_500_000_000,
            rings: kind == NoticeKind::Asks,
        },
    });
    let pairings = [
        Pairing::Trying,
        Pairing::Done {
            host: host(),
            name: "Server".into(),
        },
        Pairing::Failed {
            problem: "The code is wrong.".into(),
        },
    ];
    let mut shows = vec![
        Show::Hosts {
            hosts: hosts.into(),
        },
        Show::Hosts { hosts: Vec::new() },
        Show::List {
            list: List {
                sessions: sessions.into(),
                more: 12,
                is_coming: true,
            },
        },
        Show::Models {
            host: host(),
            models: vec![Model {
                id: "example-large".into(),
                name: "Example Large".into(),
                size: "200k tokens".into(),
                levels: vec!["low".into(), "high".into()],
                contexts: vec![Context {
                    tier: "long".into(),
                    label: "Long".into(),
                    about: "Up to 1M tokens. It costs twice as much.".into(),
                    is_default: true,
                }],
            }],
        },
        Show::Folders {
            host: host(),
            folders: Folders::Recent {
                folders: vec![folder("site"), folder("app")],
            },
        },
        Show::Folders {
            host: host(),
            folders: Folders::Inside {
                folder: folder("site"),
                can_work: true,
                above: some("/srv/"),
                folders: vec![folder("site/a")],
                is_coming: false,
                problem: some("There's no such folder."),
            },
        },
        Show::Begun {
            session: session.clone(),
            folder: "/srv/site".into(),
        },
        Show::Talk {
            session: session.clone(),
            talk: talk.into(),
        },
        Show::Talk {
            session: session.clone(),
            talk: Box::default(),
        },
        Show::Rows {
            session: session.clone(),
            is_new: true,
            changes: vec![Change {
                at: 0,
                remove: 0,
                rows: rows.collect(),
            }],
            place: Some(Place { row: 3, share: 0.5 }),
        },
        Show::Rows {
            session: session.clone(),
            is_new: false,
            changes: vec![Change {
                at: 7,
                remove: 2,
                rows: Vec::new(),
            }],
            place: None,
        },
        Show::Draft {
            session: session.clone(),
            text: "Half a thou".into(),
        },
        Show::Returned {
            session: session.clone(),
            text: "And then?".into(),
        },
        Show::Attached {
            session: session.clone(),
            images: vec![
                Attached {
                    id: "cd34".into(),
                    name: some("holiday.jpg"),
                    file: "/data/images/cd34".into(),
                },
                Attached {
                    id: "ef56".into(),
                    name: None,
                    file: "/data/images/ef56".into(),
                },
            ],
            done: Some("/data/new/2.png".into()),
        },
        Show::Attached {
            session: session.clone(),
            images: Vec::new(),
            done: None,
        },
        Show::Image {
            image: "ab12".into(),
            most: Some(512),
            picture: Picture::There {
                file: "/cache/images/ab12-512".into(),
            },
        },
        Show::Image {
            image: "ab12".into(),
            most: None,
            picture: Picture::Failed {
                problem: "This picture is damaged.".into(),
            },
        },
        Show::NoticeOver { session },
        Show::Awake { is_needed: true },
        Show::Checked,
        Show::Problem {
            text: "That didn't work.".into(),
        },
        Show::NotSaved { problem: None },
        Show::NotSaved {
            problem: some("The disk is full."),
        },
        Show::Crashed,
    ];
    shows.extend(pairings.map(|state| Show::Pairing { state }));
    shows.extend(readies);
    shows.extend(notices);
    shows
}

fn kind_of_show(show: &Show) -> usize {
    match show {
        Show::Hosts { .. } => 0,
        Show::Pairing { .. } => 1,
        Show::List { .. } => 2,
        Show::Talk { .. } => 3,
        Show::Rows { .. } => 4,
        Show::Ready { .. } => 5,
        Show::Draft { .. } => 6,
        Show::Notice { .. } => 7,
        Show::NoticeOver { .. } => 8,
        Show::Problem { .. } => 9,
        Show::Crashed => 10,
        Show::NotSaved { .. } => 19,
        Show::Returned { .. } => 11,
        Show::Awake { .. } => 12,
        Show::Checked => 13,
        Show::Models { .. } => 14,
        Show::Folders { .. } => 15,
        Show::Begun { .. } => 16,
        Show::Attached { .. } => 17,
        Show::Image { .. } => 18,
    }
}

fn image(name: &str, size: Option<(u32, u32)>) -> Image {
    Image {
        id: "ab12".into(),
        name: name.into(),
        size,
        is_missing: false,
    }
}

fn plain(text: &str) -> Text {
    Text {
        text: text.into(),
        ..Text::default()
    }
}

fn contents() -> Vec<Content> {
    let styled = Text {
        text: "Look at main.rs and example.com".into(),
        styles: vec![8, 15, 24, 20, 31, 16],
        links: vec![
            Link {
                start: 8,
                end: 15,
                address: None,
                is_only_there: false,
                label: "src/main.rs:12".into(),
            },
            Link {
                start: 20,
                end: 31,
                address: some("https://example.com"),
                is_only_there: true,
                label: "https://example.com".into(),
            },
        ],
    };
    let nest = Nested {
        inside: "ql".into(),
        shared: 1,
        markers: vec!["2.".into(), "[x]".into()],
    };
    let line = |what: Doing| Content::Line {
        what,
        title: plain("Ran cargo test"),
        code: Some(4),
        note: "exit code 1".into(),
        took: Some(1_500),
        since: None,
        is_open: Some(false),
    };
    let tools = [Tool::Command, Tool::Edit, Tool::Read, Tool::Other];
    let statuses = [
        Status::Active,
        Status::Asks,
        Status::Done,
        Status::Failed,
        Status::Unclear,
        Status::Over,
    ];
    let mut contents = vec![
        Content::Older { problem: None },
        Content::Older {
            problem: some("Nobody answers."),
        },
        Content::Prompt {
            text: styled.clone(),
            author: some("Laptop"),
            at: Some(1_798_500_000_000),
            is_first: true,
            is_last: true,
            is_code: false,
            images: vec![image("before.png", Some((1200, 800))), image("after", None)],
            attachments: vec!["notes.txt".into()],
            fold: some("Show all 120 lines"),
        },
        Content::Text {
            text: styled.clone(),
            heading: 2,
            is_thought: false,
            nest: nest.clone(),
            images: vec![image("chart.png", Some((640, 480)))],
        },
        Content::Text {
            text: plain("Plain."),
            heading: 0,
            is_thought: true,
            nest: Nested::default(),
            images: Vec::new(),
        },
        Content::Code {
            text: plain("fn main() {}"),
            info: "rust".into(),
            is_first: true,
            is_last: false,
            nest: Nested::default(),
        },
        Content::Table {
            columns: vec![Column {
                side: 2,
                least: 3.5,
                most: 12.0,
            }],
            rows: vec![vec![plain("Head")], vec![styled.clone()]],
            has_head: true,
            nest: Nested::default(),
            images: vec![image("cell", None)],
        },
        Content::Rule { nest },
        line(Doing::Thought { is_over: true }),
        line(Doing::Group {
            is_live: true,
            has_problem: false,
        }),
        Content::Line {
            what: Doing::Group {
                is_live: false,
                has_problem: true,
            },
            title: plain("4 calls"),
            code: None,
            note: String::new(),
            took: None,
            since: Some(1_798_500_000_000),
            is_open: None,
        },
        Content::Caption {
            text: plain("Output"),
        },
        Content::Images {
            images: vec![image("chart.png", Some((640, 480)))],
            is_strip: false,
        },
        Content::Images {
            images: vec![image("shot.png", None); 3],
            is_strip: true,
        },
        Content::Images {
            images: vec![Image {
                is_missing: true,
                ..image("old.png", None)
            }],
            is_strip: false,
        },
        Content::Box {
            text: plain("cargo test"),
            is_command: true,
            is_first: true,
            is_last: true,
        },
        Content::Diff {
            text: plain("old\nnew"),
            lines: vec![
                DiffLine {
                    sign: '-',
                    goes_on: false,
                    number: Some(3),
                    start: 0,
                    end: 3,
                    changed: Some((0, 3)),
                },
                DiffLine {
                    sign: '+',
                    goes_on: true,
                    number: None,
                    start: 4,
                    end: 7,
                    changed: None,
                },
            ],
            is_first: true,
            is_last: false,
        },
        Content::Fold {
            text: "120 more lines".into(),
        },
        Content::Toggle {
            text: "What that means".into(),
            is_open: true,
        },
        Content::Extension {
            name: "charts".into(),
        },
        Content::Drawing,
        Content::Question {
            title: "The agent wants to run a command".into(),
            device: some("Server"),
            reason: styled,
        },
        Content::Footer {
            end: End::Done,
            parts: vec!["12 s".into(), "0.3 credits".into()],
        },
        Content::Working {
            activity: some("Running cargo test"),
            since: Some(1_798_500_000_000),
            asks: false,
            is_view_only: false,
            is_stopping: true,
            problem: some("Nobody answers."),
        },
    ];
    let calls = tools
        .iter()
        .map(|tool| (*tool, Status::Done))
        .chain(statuses.iter().map(|status| (Tool::Command, *status)));
    contents.extend(calls.map(|(tool, status)| line(Doing::Call { tool, status })));
    let signs = [
        Sign::Info,
        Sign::Warning,
        Sign::Want,
        Sign::Change,
        Sign::Quote,
    ];
    contents.extend(signs.map(|sign| Content::Remark {
        text: plain("The network"),
        sign,
    }));
    let all = [Known::All, Known::Coming, Known::Failed, Known::Hidden];
    contents.extend(all.map(|known| Content::Choice {
        device: some("Server"),
        is_view_only: known == Known::Hidden,
        known,
        answer: (known == Known::All).then_some(true),
        problem: (known == Known::Failed).then(|| "Nobody answers.".into()),
    }));
    let ways = [
        Forward::Over,
        Forward::Prompt,
        Forward::Elsewhere,
        Forward::Resume,
        Forward::SignIn,
    ];
    contents.extend(ways.map(|way| Content::Failure {
        turn: "turn-1".into(),
        text: plain("The model couldn't be reached."),
        way,
        is_resuming: way == Forward::Resume,
        problem: None,
    }));
    let ends = [End::Stopped, End::Failed, End::Steered, End::Unfinished];
    contents.extend(ends.map(|end| Content::Footer {
        end,
        parts: Vec::new(),
    }));
    contents
}

fn kind_of_content(content: &Content) -> usize {
    match content {
        Content::Older { .. } => 0,
        Content::Prompt { .. } => 1,
        Content::Text { .. } => 2,
        Content::Code { .. } => 3,
        Content::Table { .. } => 4,
        Content::Rule { .. } => 5,
        Content::Line { .. } => 6,
        Content::Caption { .. } => 7,
        Content::Box { .. } => 8,
        Content::Diff { .. } => 9,
        Content::Fold { .. } => 10,
        Content::Toggle { .. } => 11,
        Content::Remark { .. } => 12,
        Content::Extension { .. } => 13,
        Content::Drawing => 14,
        Content::Question { .. } => 15,
        Content::Choice { .. } => 16,
        Content::Failure { .. } => 17,
        Content::Footer { .. } => 18,
        Content::Working { .. } => 19,
        Content::Images { .. } => 20,
    }
}

/// Whether all kinds up to the last one are there.
fn has_all(kinds: impl Iterator<Item = usize>, last: usize) -> bool {
    kinds.collect::<BTreeSet<_>>().into_iter().eq(0..=last)
}

fn come_back<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(all: &[T]) {
    for one in all {
        let back: T = serde_json::from_str(&serde_json::to_string(one).unwrap()).unwrap();
        assert_eq!(&back, one);
    }
}

#[test]
fn both_halves_have_the_same_examples() {
    let (orders, shows) = (orders(), shows());
    assert!(has_all(orders.iter().map(kind_of_order), 36));
    assert!(has_all(shows.iter().map(kind_of_show), 19));
    assert!(has_all(contents().iter().map(kind_of_content), 20));
    come_back(&orders);
    come_back(&shows);
    let squares = invitation().squares().unwrap();
    let line = |y: i32| -> String {
        let squares = (0..squares.side()).map(|x| squares.is_dark(x, y));
        squares.map(|dark| if dark { '#' } else { '.' }).collect()
    };
    let squares: Vec<_> = (0..squares.side()).map(line).collect();
    let examples = json!({ "orders": orders, "shows": shows, "squares": squares });
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE);
    if std::env::var_os("SEPULKIT_WRITE_EXAMPLES").is_some() {
        let text = serde_json::to_string_pretty(&examples).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text + "\n").unwrap();
    }
    let written = fs::read(&file).unwrap_or_default();
    let written: Value = serde_json::from_slice(&written).unwrap_or_default();
    assert!(
        written == examples,
        "the examples have changed. Run this again with SEPULKIT_WRITE_EXAMPLES=1, and look at \
         Messages.kt"
    );
}
