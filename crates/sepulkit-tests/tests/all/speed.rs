//! How long people wait. These are measurements, not tests:
//!
//! ```text
//! cargo test --release -p sepulkit-tests --test all -- --ignored --nocapture speed
//! ```
//!
//! The one about extensions needs `SEPULKIT_ENGINE` and `SEPULKIT_BUILDER`, with release builds of both.

use std::{
    collections::HashMap,
    env, fs,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use ahp_types::{
    actions::{SessionIsReadChangedAction, StateAction},
    state::{SessionStatus, SessionSummary},
};
use sepulkit_link::{
    client::{self, Target},
    devices::Rights,
    extensions::{
        CHANGE_EXTENSION, ChangeExtension, Changed, ChangedTo, EXTENSIONS, Event, ExtensionChange,
        PANEL_EVENT, PUBLISH_EXTENSION, PublishExtension, PublishResult,
    },
    remote::reach::Way,
};
use sepulkit_tests::{
    COPILOT,
    script::{Step, call, micros_now, prompt, say},
};
use serde_json::json;
use uuid::Uuid;

use crate::{
    copilot::Copilot,
    extensions::{change, event_in, ext, panel, start},
    imports::{ONLY_WHEN_OPENED, new_log},
    pair,
    rig::{Follower, Rig, Talk, options, turn_started},
};

fn print_head() {
    println!(
        "{:<58} {:>7} {:>7} {:>7}",
        "in milliseconds", "median", "95%", "longest"
    );
}

/// The median, what 95% stay below, and the longest, in milliseconds.
fn sum_up(what: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |percent: usize| times[(times.len() * percent / 100).min(times.len() - 1)];
    let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
    println!(
        "{what:<58} {:>7.1} {:>7.1} {:>7.1}   ({} times)",
        ms(at(50)),
        ms(at(95)),
        ms(at(100)),
        times.len()
    );
    at(95)
}

/// The time from sending a prompt in the client to the request to the model.
async fn prompts(rig: &Rig, client: &mut Follower, talk: &Talk, name: &str) -> Vec<Duration> {
    let mut sent = HashMap::new();
    for number in 0..200 {
        let title = format!("{name} {number}");
        sent.insert(title.clone(), micros_now());
        client.ask(talk, &title).await;
        // People don't write prompts one right after another.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let requests = rig.requests().into_iter();
    let times = requests.filter_map(|request| {
        let sent = sent.get(&request.title)?;
        Some(Duration::from_micros(request.at - sent))
    });
    let times: Vec<Duration> = times.collect();
    assert_eq!(times.len(), sent.len());
    times
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_from_a_prompt_to_the_request() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    print_head();

    let talk = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &talk, "short").await;
    sum_up("from a prompt to the request, in a new session", times);

    for number in 0..1_500 {
        client.ask(&talk, &format!("earlier {number}")).await;
    }
    let times = prompts(&rig, &mut client, &talk, "long").await;
    sum_up("the same after 1,700 turns", times);

    // Three others are busy: each streams a reply, then runs a command that prints a lot.
    let mut busy = rig.client().await;
    let steps: Vec<Step> = (0..400)
        .map(|step| Step {
            say: format!("Step {step}. {}", "Some words. ".repeat(40)),
            pieces: 100,
            pause: 10,
            ..call(
                "run",
                json!({ "id": format!("busy{step}"), "ms": 200, "lines": 200 }),
            )
        })
        .collect();
    for _ in 0..3 {
        let talk = busy.new_session(&rig).await;
        busy.prompt(&talk, "busy", &prompt("Busy", &steps))
            .await
            .unwrap();
    }
    let quiet = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &quiet, "load").await;
    sum_up("the same while three other agents are busy", times);

    let mut waits = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        client
            .client
            .request::<serde_json::Value>("ping", json!({}))
            .await
            .unwrap();
        waits.push(start.elapsed());
    }
    sum_up("from a question to the answer, at the same time", waits);
}

/// The same as [`Follower::prompt`], but whatever happens in the meantime can be seen at once.
fn send(client: &Follower, talk: &Talk, title: &str) {
    let (asking, chat) = (client.client.clone(), talk.chat.clone());
    let prompt = turn_started(&Uuid::now_v7().to_string(), title);
    tokio::spawn(async move { asking.dispatch(&chat, &prompt).await.unwrap() });
}

/// Who says that the agent is done: the conversation or the list. A phone in a pocket hears of it two seconds after the
/// list, on purpose.
#[derive(Clone, Copy, PartialEq)]
enum Says {
    Chat,
    Row,
}

fn says_end(event: &client::Event, talk: &Talk) -> Option<Says> {
    use client::Event::{Changed, SessionChanged};
    match event {
        Changed(change) if change.channel == talk.chat => {
            matches!(change.action, StateAction::ChatTurnComplete(_)).then_some(Says::Chat)
        }
        SessionChanged { session, changes } if *session == talk.session => {
            let status = SessionStatus(changes.status?);
            (!status.contains(SessionStatus::InProgress)).then_some(Says::Row)
        }
        _ => None,
    }
}

/// When each of these has said it.
async fn ends(client: &mut Follower, talk: &Talk, all: &[Says]) -> Vec<u64> {
    let mut times = vec![None; all.len()];
    while times.contains(&None) {
        client.next().await;
        let now = micros_now();
        let said = client.events.last().and_then(|it| says_end(it, talk));
        let place = all.iter().position(|it| Some(*it) == said);
        if let Some(time) = place.map(|place| &mut times[place]) {
            time.get_or_insert(now);
        }
    }
    times.into_iter().flatten().collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_at_the_end_of_a_turn() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    client.ask(&talk, "first").await;
    let all = [Says::Chat, Says::Row];
    let (mut ended, mut sent) = (HashMap::new(), HashMap::new());
    let (mut later, mut later_if_seen) = (Vec::new(), Vec::new());
    let between = |times: &[u64]| Duration::from_micros(times[1].saturating_sub(times[0]));
    for number in 0..200 {
        // Until nothing of the last turn is on its way any more.
        tokio::time::sleep(Duration::from_millis(30)).await;
        while client.try_next() {}
        let title = format!("one {number}");
        send(&client, &talk, &title);
        let times = ends(&mut client, &talk, &all).await;
        ended.insert(title, times[0]);
        later.push(between(&times));

        // The user looks at it while it's at work. So its end is news again, and there's more to save.
        let slow = Step {
            pieces: 2,
            pause: 50,
            ..say("Done.")
        };
        send(&client, &talk, &prompt("Take your time", &[slow]));
        let is_busy = |it: &Follower| it.chat(&talk).active_turn.as_ref().map(drop);
        client.until("the start", is_busy).await;
        let seen = StateAction::SessionIsReadChanged(SessionIsReadChangedAction { is_read: true });
        client.client.dispatch(&talk.session, &seen).await.unwrap();
        let times = ends(&mut client, &talk, &all).await;
        later_if_seen.push(between(&times));

        // They've already written the next prompt, and send it at the very moment when the last turn is over.
        send(&client, &talk, &format!("two {number}"));
        ends(&mut client, &talk, &all[..1]).await;
        let title = format!("three {number}");
        sent.insert(title.clone(), micros_now());
        send(&client, &talk, &title);
        ends(&mut client, &talk, &all[..1]).await;
    }
    print_head();
    let requests = rig.requests();
    let asked = |title: &String| {
        let request = requests.iter().find(|it| it.title == *title);
        request.map(|it| it.at).unwrap()
    };
    let took = ended.iter().map(|(title, ended)| ended - asked(title));
    sum_up(
        "from the last request until the conversation says it's done",
        took.map(Duration::from_micros).collect(),
    );
    sum_up("from then until the list says so, too", later);
    sum_up(
        "the same if the user has looked at it meanwhile",
        later_if_seen,
    );
    let waits = sent.iter().map(|(title, sent)| asked(title) - sent);
    sum_up(
        "from a prompt at that moment to the request",
        waits.map(Duration::from_micros).collect(),
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_during_an_import() {
    let copilot = Copilot::new();
    let rig = Rig::with_copilot(copilot.home());
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let output = "All of this was printed by a command.\n".repeat(250);
    let mut random: u64 = 1;
    for number in 1..=20 {
        let mut log = new_log(&copilot, &rig, number);
        // Real ones are just as different.
        let turns = if number == 10 { 150 } else { 10 };
        for turn in 0..turns {
            log.prompt(&format!("Old prompt {turn}"));
            // Images are more than half of what's in real sessions.
            for call in 0..8 {
                let is_large = (turn % 4, call) == (0, 0);
                let content: Vec<u8> = std::iter::repeat_with(|| {
                    random = random.wrapping_mul(6_364_136_223_846_793_005) + 1;
                    (random >> 56) as u8
                })
                .take(if is_large { 1_000_000 } else { 60_000 })
                .collect();
                log.image(&content);
                let id = format!("{turn}-{call}");
                log.call(&id, "view", json!({ "path": "a.txt" }));
                log.result(&id, &output.repeat(4));
            }
        }
    }
    rig.start_host();
    let mut client = rig.client().await;
    assert_eq!(client.list().await.len(), 20);
    let talk = client.new_session(&rig).await;
    print_head();
    let mut quiet = prompts(&rig, &mut client, &talk, "before").await;
    let importing = tokio::spawn({
        let other = rig.client().await;
        async move { other.import(true).await }
    });
    let left = |it: &Follower| it.mirror.host.as_ref()?.importing;
    client.until("the import", left).await;
    let mut times = Vec::new();
    for round in 0.. {
        let name = format!("import {round}");
        let new = prompts(&rig, &mut client, &talk, &name).await;
        if left(&client).is_none() {
            break;
        }
        times.extend(new);
    }
    assert_eq!(importing.await.unwrap().new, 20);
    // Other programs may be busy, more or less so over time.
    quiet.extend(prompts(&rig, &mut client, &talk, "after").await);
    sum_up("from a prompt to the request, without an import", quiet);
    sum_up("the same during an import", times);
}

#[test]
#[ignore = "it only measures"]
fn speed_of_starting_the_client() {
    let rig = Rig::new();
    let run = |arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        let command = command.stdout(Stdio::null()).stderr(Stdio::null());
        let start = Instant::now();
        assert!(command.status().unwrap().success());
        start.elapsed()
    };
    print_head();
    run(&["list"]);
    sum_up(
        "`sepulkit --version`, to compare",
        (0..50).map(|_| run(&["--version"])).collect(),
    );
    let times = (0..100).map(|_| run(&["list"])).collect();
    sum_up(
        "`sepulkit list` with a running host, from start to end",
        times,
    );
    let cold = (0..30).map(|_| {
        run(&["stop-host"]);
        run(&["list"])
    });
    sum_up("the same if it has to start the host", cold.collect());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_of_opening_a_long_session() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    // The newest turns are heavy, with 300 calls each.
    for number in 0..1_000 {
        client.ask(&talk, &format!("earlier {number}")).await;
    }
    for turn in 0..5 {
        let mut steps: Vec<Step> = (0..300)
            .map(|step| Step {
                say: format!("Step {step} of turn {turn}."),
                ..call("print", json!({ "bytes": 1_500 }))
            })
            .collect();
        steps.push(say("Done."));
        client
            .ask(&talk, &prompt(&format!("Heavy {turn}"), &steps))
            .await;
    }
    print_head();
    for turns in [1, 3, 20] {
        let mut times = Vec::new();
        for _ in 0..20 {
            let mut other = rig.client().await;
            let start = Instant::now();
            other.open(&talk, Some(turns)).await;
            times.push(start.elapsed());
        }
        sum_up(
            &format!("opening a session, with its last {turns} turns"),
            times,
        );
    }
}

/// Both are on this computer. So this is what Sepulkit adds to a network, see `network` for those.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_with_another_device() {
    let (server, laptop) = (Rig::new(), Rig::new());
    let address = pair::direct_way_to(&server);
    server.start_host();
    let device = pair::introduce(&server, &address, &laptop, Rights::Full).await;
    let folder = laptop.place.folder.clone();
    let there = options(Target::There(Way { folder, device }));
    print_head();
    let mut times = Vec::new();
    for _ in 0..50 {
        let start = Instant::now();
        Follower::connect(there.clone()).await;
        times.push(start.elapsed());
    }
    sum_up("connecting to a host on another device", times);

    let mut client = Follower::connect(there).await;
    let mut times = Vec::new();
    for _ in 0..200 {
        let start = Instant::now();
        client.list().await;
        times.push(start.elapsed());
    }
    sum_up("from a question to the answer", times);
    let talk = client.new_session(&server).await;
    let times = prompts(&server, &mut client, &talk, "far").await;
    sum_up("from a prompt to the request", times);

    let mut times = Vec::new();
    for round in 0..20 {
        server.kill_host();
        tokio::time::sleep(Duration::from_millis(500 + round * 731 % 4_000)).await;
        server.start_host();
        let start = Instant::now();
        client.list().await;
        times.push(start.elapsed());
    }
    sum_up("from the start of the next host to its first answer", times);
}

/// Opens sessions one after another.
#[derive(Default)]
struct Opened {
    /// How long it took until there was something to see.
    first: Vec<Duration>,
    /// And until all of it was there.
    whole: Vec<Duration>,
    /// The size of the largest session, and both times for that one.
    largest: (u64, Duration, Duration),
    /// How many turns were there from the start and are still the same, and how many aren't.
    same: usize,
    different: usize,
    /// How many turns were there from the start and are gone, or have another ID.
    gone: usize,
    failed: usize,
}

impl Opened {
    /// `size` is the one of Copilot's log.
    async fn open(&mut self, client: &mut Follower, summary: &SessionSummary, size: u64) {
        let (_, name) = summary.resource.split_once(":/").unwrap();
        let talk = Talk::named(name);
        client.events.clear();
        let start = Instant::now();
        for (channel, turns) in [(&talk.session, None), (&talk.chat, Some(3))] {
            if client.client.subscribe(channel, turns).await.is_err() {
                self.failed += 1;
                return;
            }
        }
        let is_there = |it: &Follower| it.mirror.chats.contains_key(&talk.chat).then_some(());
        client.until("the chat", is_there).await;
        let first = start.elapsed();
        let early = client.chat(&talk).turns.clone();
        client.until_imported(&talk).await;
        let whole = start.elapsed();
        self.first.push(first);
        self.whole.push(whole);
        self.largest = self.largest.max((size, first, whole));
        let turns = &client.chat(&talk).turns;
        for early in &early {
            match turns.iter().find(|turn| turn.id == early.id) {
                Some(turn) if turn == early => self.same += 1,
                Some(_) => self.different += 1,
                None => self.gone += 1,
            }
        }
        for channel in [&talk.session, &talk.chat] {
            client.client.unsubscribe(channel);
        }
    }

    fn print(self, what: &str) {
        let (size, first, whole) = self.largest;
        println!(
            "{what}: {} didn't open. The largest has {} MB and needs {first:.1?}, and {whole:.1?} for \
             all of it. Of the first turns, {} stay the same, {} change and {} go away.",
            self.failed,
            size / 1_000_000,
            self.same,
            self.different,
            self.gone,
        );
        sum_up(&format!("{what}: something to see"), self.first);
        sum_up(&format!("{what}: all of it"), self.whole);
    }
}

/// The size of everything in this folder that has such a name, in MB.
fn size_of(folder: &Path, is_it: fn(&str) -> bool) -> u64 {
    fn bytes(folder: &Path, is_it: fn(&str) -> bool) -> u64 {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        let sizes = entries.map(|entry| match entry.metadata() {
            Ok(it) if it.is_dir() => bytes(&entry.path(), is_it),
            Ok(it) if is_it(&entry.file_name().to_string_lossy()) => it.len(),
            _ => 0,
        });
        sizes.sum()
    }
    bytes(folder, is_it) / 1_000_000
}

/// Uses the sessions of whoever runs this, and only prints numbers. `SEPULKIT_TEST_COPILOT` is
/// Copilot's folder. The copies are in `SEPULKIT_TEST_FOLDER` until this ends.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_with_real_sessions_of_copilot() {
    let home = env::var_os(COPILOT).expect("SEPULKIT_TEST_COPILOT is missing");
    let home = Path::new(&home);
    let size = |summary: &SessionSummary| {
        let (_, id) = summary.resource.split_once(":/").unwrap();
        let log = home.join("session-state").join(id).join("events.jsonl");
        fs::metadata(log).map_or(0, |it| it.len())
    };

    // At first, only what somebody opens is imported.
    let rig = Rig::with_copilot(home);
    rig.set(&json!({ ONLY_WHEN_OPENED: false }));
    let start = Instant::now();
    rig.start_host();
    let mut client = rig.client().await;
    let list = client.list().await;
    println!("The list was there after {:.1?}.", start.elapsed());
    let count =
        |is_it: &dyn Fn(&SessionSummary) -> bool| list.iter().filter(|it| is_it(it)).count();
    println!(
        "It has {} sessions. {} are archived, {} have no title, {} no folder, and {} a repository \
         with another name than their folder.",
        list.len(),
        count(&|it| SessionStatus(it.status).contains(SessionStatus::IsArchived)),
        count(&|it| it.title == "Session from Copilot"),
        count(&|it| it.working_directories.is_none()),
        count(&|it| {
            let folder = it.working_directories.iter().flatten().next();
            it.project.as_ref().map(|project| &project.uri) != folder
        }),
    );
    print_head();
    let own = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &own, "quiet").await;
    sum_up("from a prompt to the request, without an import", times);
    let mut opened = Opened::default();
    for summary in &list {
        opened.open(&mut client, summary, size(summary)).await;
    }
    opened.print("For the first time");
    rig.kill_host();
    rig.start_host();
    let mut client = rig.client().await;
    let mut opened = Opened::default();
    for summary in &list {
        opened.open(&mut client, summary, size(summary)).await;
    }
    opened.print("Once it's imported");
    drop(client);
    drop(rig);

    // Now everything is imported in the background, while the user does something else.
    let rig = Rig::with_copilot(home);
    let start = Instant::now();
    rig.start_host();
    let mut client = rig.client().await;
    let mut oldest = client.list().await.into_iter().rev().step_by(5);
    let left = |it: &Follower| it.mirror.host.as_ref()?.importing;
    client.until("the import", left).await;
    let (mut times, mut opened) = (Vec::new(), Opened::default());
    for round in 0.. {
        let own = client.new_session(&rig).await;
        times.extend(prompts(&rig, &mut client, &own, &format!("import {round}")).await);
        if left(&client).is_none() {
            break;
        }
        if let Some(summary) = oldest.next() {
            opened.open(&mut client, &summary, size(&summary)).await;
        }
    }
    let took = start.elapsed();
    sum_up("from a prompt to the request, during the import", times);
    opened.print("During the import");
    println!(
        "Everything was imported after {took:.1?}. Sepulkit's folder has {} MB, of which {} are \
         sessions.",
        size_of(&rig.place.folder, |_| true),
        size_of(&rig.place.folder, |name| name.contains(".db")),
    );
    let start = Instant::now();
    let report = client.import(false).await;
    println!(
        "Another look took {:.1?}. {} sessions had something new, and there are {} problems.",
        start.elapsed(),
        report.updated,
        report.problems.len(),
    );
}

/// Publishes something as the user. Whatever it wants is fine.
async fn publish(client: &Follower, source: &str, newest: Option<u32>) -> u32 {
    let mut wanted = PublishExtension {
        id: Uuid::now_v7(),
        channel: EXTENSIONS.into(),
        source: source.into(),
        file: None,
        change: String::new(),
        replaces: newest,
        approved: None,
    };
    loop {
        match client.ask_host(PUBLISH_EXTENSION, &wanted).await.unwrap() {
            PublishResult::Published { version, .. } => return version,
            PublishResult::Question(question) => {
                wanted.id = Uuid::now_v7();
                wanted.approved = Some(question.fingerprint);
            }
            other => panic!("{other:?}"),
        }
    }
}

const HOOK: &str = r#"
import { extension } from "sepulkit";
export default extension({
  name: "NAME",
  description: "Has nothing to say.",
  needs: { conversation: "It's a test" },
  hooks: { beforePrompt: () => undefined },
});
"#;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "it only measures"]
async fn speed_of_extensions() {
    let (rig, mut client, talk) = start().await;
    print_head();
    let times = prompts(&rig, &mut client, &talk, "without").await;
    sum_up("from a prompt to the request, without extensions", times);

    let source = include_str!("../../../sepulkit-extensions/api/examples/todo.ts");
    let mut newest = Some(publish(&client, source, None).await);
    let todos = panel(&talk, "todo.todos");
    client.open_panel(&todos).await;
    let mut times = Vec::new();
    for number in 0..100 {
        let title = format!("\"Number {number}\"");
        let source = change(source, "\"Todo\"", &title);
        let start = Instant::now();
        newest = Some(publish(&client, &source, newest).await);
        client
            .until("the new version", |it| {
                let state = it.mirror.panels.get(&todos)?;
                (state.version == newest?).then_some(())
            })
            .await;
        times.push(start.elapsed());
        // An agent needs longer than this until it has the next one.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    sum_up("from a source to its panel in the client", times);

    for number in 0..100 {
        let add = ext("todo.add", json!({ "title": format!("Task {number}") }));
        client.ask(&talk, &prompt("Add one", &[add])).await;
    }
    let mut times = Vec::new();
    for number in 0..500 {
        let tick = event_in(
            &todos,
            Event::Change {
                id: "todos/1/done".into(),
                value: Changed::Checked(number % 2 == 0),
            },
        );
        let start = Instant::now();
        // What has changed in the panel comes before the answer.
        let done = client.ask_host::<serde_json::Value>(PANEL_EVENT, tick);
        done.await.unwrap();
        times.push(start.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    sum_up("from a click to what follows, with 100 rows", times);

    let add = || ext("todo.add", json!({ "title": "Something" }));
    let steps: Vec<Step> = (0..200).map(|_| add()).collect();
    client.ask(&talk, &prompt("Add many", &steps)).await;
    let requests = rig.requests().into_iter();
    let requests: Vec<_> = requests.filter(|it| it.title == "Add many").collect();
    let times = requests.windows(2);
    let times = times.map(|pair| Duration::from_micros(pair[1].at - pair[0].at));
    sum_up(
        "a call of a tool, from one request to the next",
        times.collect(),
    );

    for name in ["first", "second", "third"] {
        publish(&client, &HOOK.replace("NAME", name), None).await;
    }
    // In this one, there's nothing to do, or the example would remind the agent of that.
    let other = client.new_session(&rig).await;
    let times = prompts(&rig, &mut client, &other, "with").await;
    sum_up("from a prompt to the request, with three hooks", times);

    // Another start, with all of them.
    for number in 0..20 {
        let source = change(source, "\"todo\"", &format!("\"todo-{number}\""));
        publish(&client, &source, None).await;
    }
    let off = ChangeExtension {
        id: Uuid::now_v7(),
        channel: EXTENSIONS.into(),
        extension: "third".into(),
        change: ExtensionChange::TurnOff,
        seen: None,
    };
    let _: ChangedTo = client.ask_host(CHANGE_EXTENSION, off).await.unwrap();
    let (mut times, mut cold) = (Vec::new(), Vec::new());
    for _ in 0..20 {
        rig.kill_host();
        let start = Instant::now();
        rig.start_host();
        let mut other = rig.client().await;
        other.follow_extensions().await;
        other.extension("todo-19", |_| true).await;
        times.push(start.elapsed());
        other.open(&talk, Some(1)).await;
        let start = Instant::now();
        other.open_panel(&todos).await;
        let is_there = |it: &Follower| it.mirror.panels.get(&todos)?.tree.as_ref().map(drop);
        other.until("the panel", is_there).await;
        cold.push(start.elapsed());
    }
    sum_up(
        "starting a host with 24 extensions, until there's a list",
        times,
    );
    sum_up("opening a panel whose extension isn't running", cold);
}
