//! What the host says to a phone in a pocket: which sessions need the user, and nothing else.

use std::time::{Duration, Instant};

use ahp_types::{
    actions::{SessionIsReadChangedAction, StateAction},
    state::{SessionStatus, SnapshotState, Turn},
};
use sepulkit_link::{
    attention::{ATTENTION, Attention, Need, NeedKind},
    client::{Event, Watched, Watcher, WatcherState},
    devices::{DEVICES, REMOVE_DEVICE, RemoveDevice, Rights},
};
use sepulkit_tests::script::{Failure, Step, call, prompt, say};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{sync::mpsc::UnboundedReceiver, time::sleep};
use uuid::Uuid;

use crate::{
    pair::{Pair, Weather},
    raw::Raw,
    rig::{Follower, Rig, Talk, in_time},
};

/// Longer than the host waits until it says something.
const LATER: Duration = Duration::from_secs(4);

/// Everything that it has said about that, the newest at the end.
pub fn said(it: &Follower) -> Vec<Attention> {
    let said = it.events.iter().filter_map(|event| match event {
        Event::State(snapshot) if snapshot.resource == ATTENTION => match &snapshot.state {
            SnapshotState::Unknown(state) => Attention::deserialize(state).ok(),
            _ => None,
        },
        Event::Changed(change) if change.channel == ATTENTION => {
            Attention::from_action(&change.action)
        }
        _ => None,
    });
    said.collect()
}

/// How often it has said something. Right after its start, a host says that it doesn't know everything yet. That
/// doesn't count, because whoever is there a moment later never hears it.
pub fn times(it: &Follower) -> usize {
    said(it).iter().filter(|it| it.is_complete).count()
}

fn needs(it: &Follower) -> Option<Vec<Need>> {
    let last = said(it).pop()?;
    last.is_complete.then_some(last.needs)
}

pub async fn phone(rig: &Rig) -> Follower {
    let mut phone = rig.client().await;
    phone.client.subscribe(ATTENTION, None).await.unwrap();
    phone.until("everything that needs the user", needs).await;
    phone
}

/// Waits until this is all that needs the user.
pub async fn until(phone: &mut Follower, wanted: &[(NeedKind, &str)]) -> Vec<Need> {
    phone
        .until(&format!("{wanted:?}"), |it| {
            let needs = needs(it)?;
            let short = needs.iter().map(|need| (need.kind, need.text.as_str()));
            short.eq(wanted.iter().copied()).then_some(needs)
        })
        .await
}

pub async fn read(client: &Follower, talk: &Talk) {
    let seen = StateAction::SessionIsReadChanged(SessionIsReadChangedAction { is_read: true });
    client.client.dispatch(&talk.session, &seen).await.unwrap();
}

fn write() -> Step {
    call("write", json!({ "path": "a.txt", "content": "x" }))
}

fn broken(times: u32) -> Step {
    Step {
        fail: times,
        error: Some(Failure::Rejected("No, thanks.".into())),
        ..Step::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_that_needs_the_user_is_said_once() {
    let rig = Rig::with_host();
    let (mut client, mut phone) = (rig.client().await, phone(&rig).await);
    assert_eq!(needs(&phone).unwrap(), []);

    let talk = client.new_session(&rig).await;
    let long = format!("I've **done** it. {}", "x".repeat(400));
    let text = prompt("Write it down", &[write(), say(&long)]);
    client.prompt(&talk, "first", &text).await.unwrap();
    let question = client.question(&talk).await;
    let [need] = &until(&mut phone, &[(NeedKind::Asks, "Write a.txt")]).await[..] else {
        unreachable!("it's only one");
    };
    assert_eq!(
        (&*need.session, &*need.title, &*need.id, need.is_cut),
        (&*talk.session, "Write it down", &*question.1, false)
    );
    client.answer(&talk, &question, true, None).await.unwrap();
    let need = until(&mut phone, &[(NeedKind::Done, &long[..300])]).await;
    assert!(need[0].is_cut);

    // It has failed, and it fails again when the user wants it to go on. That's news, too.
    let failed = client.ask(&talk, &prompt("Again", &[broken(2)])).await;
    let first = until(&mut phone, &[(NeedKind::Failed, "No, thanks.")]).await;
    let again = json!({ "type": "chat/turnResume", "turnId": failed.id });
    let again: StateAction = serde_json::from_value(again).unwrap();
    client.client.dispatch(&talk.chat, &again).await.unwrap();
    let second = phone.until("another failure", |it| {
        let needs = needs(it)?;
        let is_it = |need: &Need| need.kind == NeedKind::Failed && need.id != first[0].id;
        needs.first().is_some_and(is_it).then_some(())
    });
    second.await;

    read(&client, &talk).await;
    until(&mut phone, &[]).await;
    // The answer, the end of the turn, two failures, and that somebody has seen it.
    let count = times(&phone);
    assert!(count <= 8, "it has said {count} things");
}

/// It goes on when that has ended, and has more to say then. A server is something else.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_waits_for_something_isnt_done() {
    let rig = Rig::with_host();
    let (mut client, mut phone) = (rig.client().await, phone(&rig).await);
    let talk = client.new_session(&rig).await;
    let start = |id: &str, kind: &str| {
        rig.hold(id);
        call("run", json!({ "id": id, "background": kind }))
    };
    let steps = [
        start("server", "server"),
        start("tests", "task"),
        say("They run."),
        say("They've passed."),
    ];
    client.ask(&talk, &prompt("Test it", &steps)).await;
    sleep(LATER).await;
    assert_eq!(times(&phone), 1, "only the start");
    rig.release("tests");
    until(&mut phone, &[(NeedKind::Done, "They've passed.")]).await;
}

/// Another agent sends a prompt, and hears what came of it.
async fn ask_as_agent(client: &mut Follower, talk: &Talk, text: &str) -> Turn {
    let id = Uuid::now_v7().to_string();
    let action = json!({
        "type": "chat/turnStarted",
        "turnId": id,
        "startedAt": "2026-01-01T00:00:00.000Z",
        "message": { "text": text, "origin": { "kind": "agent" } },
    });
    let action = serde_json::from_value(action).unwrap();
    client.client.dispatch(&talk.chat, &action).await.unwrap();
    client.end_of(talk, &id).await
}

/// That one waits for it, and the user only for the end of all of it.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_rings_for_what_another_agent_has_asked_for() {
    let rig = Rig::with_host();
    let (mut client, phone) = (rig.client().await, phone(&rig).await);
    let talk = client.new_session(&rig).await;
    rig.hold("tests");
    let steps = [
        call("run", json!({ "id": "tests", "background": "task" })),
        say("They run."),
        say("They've passed."),
    ];
    ask_as_agent(&mut client, &talk, &prompt("Test it", &steps)).await;
    rig.release("tests");
    client
        .until("the end of the tests", |it| {
            (it.chat(&talk).turns.len() == 2).then_some(())
        })
        .await;
    sleep(LATER).await;
    assert_eq!(times(&phone), 1, "only the start");
    let status = SessionStatus(client.list().await[0].status);
    assert!(!status.contains(SessionStatus::IsRead), "it's still new");

    // The next host only knows the session from the disk.
    rig.kill_host();
    rig.start_host();
    let mut phone = self::phone(&rig).await;
    assert_eq!(needs(&phone).unwrap(), []);
    ask_as_agent(&mut client, &talk, &prompt("Again", &[broken(1)])).await;
    until(&mut phone, &[(NeedKind::Failed, "No, thanks.")]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_agent_gets_between_the_user_and_what_they_wait_for() {
    let rig = Rig::with_host();
    let (mut client, mut phone) = (rig.client().await, phone(&rig).await);
    let talk = client.new_session(&rig).await;
    // They haven't seen this answer yet.
    client.ask(&talk, &prompt("One", &[say("My own.")])).await;
    ask_as_agent(&mut client, &talk, &prompt("Two", &[say("Not mine.")])).await;
    until(&mut phone, &[(NeedKind::Done, "Not mine.")]).await;

    // They've seen this one, but it isn't the end.
    rig.hold("tests");
    let steps = [
        call("run", json!({ "id": "tests", "background": "task" })),
        say("They run."),
    ];
    client.ask(&talk, &prompt("Test it", &steps)).await;
    read(&client, &talk).await;
    until(&mut phone, &[]).await;
    let steps = [say("Not mine."), say("They've passed.")];
    ask_as_agent(&mut client, &talk, &prompt("Three", &steps)).await;
    rig.release("tests");
    until(&mut phone, &[(NeedKind::Done, "They've passed.")]).await;
}

/// Somebody sits at the computer and sees everything that happens. Their phone stays silent.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_hears_of_what_was_seen_at_once() {
    let rig = Rig::with_host();
    let (mut client, mut phone) = (rig.client().await, phone(&rig).await);
    let talk = client.new_session(&rig).await;
    for number in 0..3 {
        client.ask(&talk, &format!("Number {number}")).await;
        read(&client, &talk).await;
    }
    // They've stopped this one, so they know that it doesn't go on.
    let endless = Step {
        hang: true,
        ..say("Endless")
    };
    let text = prompt("Go on", &[endless]);
    client.prompt(&talk, "endless", &text).await.unwrap();
    client.stop(&talk, "endless").await.unwrap();
    client.end_of(&talk, "endless").await;
    sleep(LATER).await;

    let other = client.new_session(&rig).await;
    client
        .ask(&other, &prompt("Another one", &[say("Hi.")]))
        .await;
    until(&mut phone, &[(NeedKind::Done, "Hi.")]).await;
    assert_eq!(times(&phone), 2, "only the start and the last one");
}

/// Sepulkit changes to another version. Nobody has seen what was there before, so the phone keeps its
/// notifications, and none of them rings again.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_host_says_the_same() {
    let rig = Rig::with_host();
    let (mut client, mut phone) = (rig.client().await, phone(&rig).await);
    let mut talks = Vec::new();
    for _ in 0..4 {
        talks.push(client.new_session(&rig).await);
    }
    client
        .ask(&talks[0], &prompt("Done", &[say("It's done.")]))
        .await;
    client.ask(&talks[1], &prompt("Failed", &[broken(1)])).await;
    let ask = prompt("Asks", &[write(), say("Thanks.")]);
    client.prompt(&talks[2], "asks", &ask).await.unwrap();
    client.question(&talks[2]).await;
    client.ask(&talks[3], &prompt("Seen", &[say("Bye.")])).await;
    read(&client, &talks[3]).await;
    let wanted = [
        (NeedKind::Asks, "Write a.txt"),
        (NeedKind::Failed, "No, thanks."),
        (NeedKind::Done, "It's done."),
    ];
    let before = until(&mut phone, &wanted).await;

    rig.kill_host();
    phone
        .until("the end", |it| (!it.is_connected).then_some(()))
        .await;
    let known = phone.events.len();
    rig.start_host();
    phone
        .until("the next host", |it| it.is_connected.then_some(()))
        .await;
    let after = phone.until("everything", |it| {
        let new = it.events.iter().skip(known);
        let is_news = |event: &Event| match event {
            Event::State(snapshot) => snapshot.resource == ATTENTION,
            Event::Changed(change) => change.channel == ATTENTION,
            _ => false,
        };
        needs(it).filter(|_| new.clone().any(is_news))
    });
    assert_eq!(after.await, before);
    sleep(LATER).await;
    assert_eq!(needs(&phone).unwrap(), before);

    let question = client.question(&talks[2]).await;
    client
        .answer(&talks[2], &question, true, None)
        .await
        .unwrap();
    let wanted = [
        (NeedKind::Failed, "No, thanks."),
        (NeedKind::Done, "Thanks."),
        (NeedKind::Done, "It's done."),
    ];
    until(&mut phone, &wanted).await;
    // Whoever comes back after a break hears what's true by then.
    let params = json!({ "channel": talks[1].session });
    let deleted = client.client.request::<Value>("disposeSession", params);
    deleted.await.unwrap();
    until(&mut phone, &[wanted[1], wanted[2]]).await;
}

async fn rest(pair: &Pair) -> Raw {
    let mut raw = Raw::over(pair.knock().await);
    let params = json!({
        "channel": "ahp-root://",
        "protocolVersions": ["1.1.0"],
        "clientId": raw.name,
        "initialSubscriptions": [ATTENTION],
        "_meta": { "sepulkit": { "rests": true } },
    });
    let answer = raw.request("initialize", params).await;
    assert_eq!(
        answer["result"]["_meta"]["sepulkit"]["silence"], 3600,
        "{answer}"
    );
    let shown = &answer["result"]["snapshots"][0];
    assert_eq!(shown["resource"], ATTENTION, "{answer}");
    raw
}

/// A phone doesn't say that it's gone. When it's back, its last connection would stay for an hour.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_rests_only_once() {
    let pair = Pair::with_rights(Rights::ViewOnly).await;
    let mut other = Raw::over(pair.knock().await);
    let hello = other.hello(&[]).await;
    assert!(hello["_meta"]["sepulkit"]["silence"].is_null(), "{hello}");
    let mut first = rest(&pair).await;
    let mut second = rest(&pair).await;
    while first.next().await.is_some() {}
    // The others stay.
    for raw in [&mut second, &mut other] {
        let answer = raw
            .request("ping", json!({ "channel": "ahp-root://" }))
            .await;
        assert!(answer["error"].is_null(), "{answer}");
    }
}

/// A phone in a pocket.
struct Pocket {
    watcher: Watcher,
    news: UnboundedReceiver<Watched>,
    attention: Attention,
    state: WatcherState,
    is_busy: bool,
}

impl Pocket {
    fn new(pair: &Pair) -> Self {
        let (watcher, news) = Watcher::start(pair.way.clone(), "a phone".into(), "1".into());
        Self {
            watcher,
            news,
            attention: Attention::default(),
            state: WatcherState::Looking,
            is_busy: true,
        }
    }

    async fn hear(&mut self) {
        match self.news.recv().await.expect("it goes on forever") {
            Watched::Attention(attention) => self.attention = attention,
            Watched::State(state) => self.state = state,
            Watched::Busy(is_busy) => self.is_busy = is_busy,
        }
    }

    async fn until(&mut self, what: &str, look: impl Fn(&Self) -> bool) {
        let waiting = async {
            while !look(self) {
                self.hear().await;
            }
        };
        in_time(what, waiting).await;
    }

    async fn until_it_is(&mut self, wanted: WatcherState) {
        let what = format!("{wanted:?}");
        self.until(&what, |it| it.state == wanted && !it.is_busy)
            .await;
    }

    async fn until_needed(&mut self, wanted: &[(NeedKind, &str)]) {
        let is_it = |it: &Self| {
            let needs = it.attention.needs.iter();
            let short = needs.map(|need| (need.kind, need.text.as_str()));
            it.attention.is_complete && short.eq(wanted.iter().copied())
        };
        self.until(&format!("{wanted:?}"), is_it).await;
    }
}
/// Nothing goes over the line as long as nobody is needed, whatever the agents do.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_in_a_pocket_only_wakes_up_when_somebody_is_needed() {
    let pair = Pair::new().await;
    let mut phone = Pocket::new(&pair);
    phone.until_needed(&[]).await;
    phone.until_it_is(WatcherState::Connected).await;

    let mut client = pair.server.client().await;
    let talk = client.new_session(&pair.server).await;
    sleep(Duration::from_millis(500)).await;
    let before = pair.line.passed();
    let run = |id: &str| call("run", json!({ "id": id, "lines": 200, "ms": 300 }));
    let long = Step {
        pieces: 100,
        pause: 5,
        ..say(&"A long answer. ".repeat(200))
    };
    let start = Instant::now();
    client
        .ask(&talk, &prompt("Work", &[run("a"), run("b"), long]))
        .await;
    read(&client, &talk).await;
    sleep(LATER).await;
    assert!(start.elapsed() > LATER);
    assert_eq!(pair.line.passed(), before);

    let text = prompt("Write it down", &[write(), say("It's done.")]);
    client.prompt(&talk, "p", &text).await.unwrap();
    phone.until_needed(&[(NeedKind::Asks, "Write a.txt")]).await;
    phone.until("sleep", |it| !it.is_busy).await;
}

/// Nobody tells a phone that its connection is dead, so it has to ask now and then.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_in_a_pocket_finds_the_way_back() {
    let pair = Pair::new().await;
    let mut phone = Pocket::new(&pair);
    phone.until_it_is(WatcherState::Connected).await;
    let start = Instant::now();
    assert!(phone.watcher.check().await);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );

    let mut client = pair.server.client().await;
    let talk = client.new_session(&pair.server).await;
    pair.line.forget();
    client.ask(&talk, &prompt("Hello", &[say("Hi.")])).await;
    assert!(phone.watcher.check().await);
    phone.until_needed(&[(NeedKind::Done, "Hi.")]).await;

    // The computer is off. The phone looks for it for a moment, and then it waits.
    pair.line.set(Weather::Gone);
    pair.line.forget();
    assert!(!phone.watcher.check().await);
    let is_away = |it: &Pocket| matches!(it.state, WatcherState::Away(_)) && !it.is_busy;
    phone.until("the reason", is_away).await;
    pair.line.set(Weather::Fine);
    sleep(Duration::from_secs(2)).await;
    assert!(phone.news.is_empty(), "nobody has asked it to look");
    phone.watcher.look_again();
    phone.until("the way", |it| !is_away(it)).await;
    phone.until_it_is(WatcherState::Connected).await;

    // A new host is there again at once, and so is the phone.
    pair.server.kill_host();
    pair.server.start_host();
    phone
        .until("the end", |it| it.state == WatcherState::Looking)
        .await;
    phone.until_it_is(WatcherState::Connected).await;
    phone.until_needed(&[(NeedKind::Done, "Hi.")]).await;

    let client = pair.server.client().await;
    let device = pair.laptop_id();
    let channel = DEVICES.into();
    let remove = RemoveDevice { channel, device };
    let removed = client.client.request::<Value>(REMOVE_DEVICE, remove).await;
    removed.unwrap();
    phone.until_it_is(WatcherState::LockedOut).await;
    let before = pair.line.passed();
    assert!(!phone.watcher.check().await);
    assert_eq!(pair.line.passed(), before, "only a new pairing helps");
}
