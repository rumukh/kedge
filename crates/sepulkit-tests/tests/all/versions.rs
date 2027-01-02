//! Sepulkit changes to other versions of itself while agents work. Hosts, supervisors and `sepulkit` are
//! real programs, and a version can have a flaw that shows sooner or later.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use ahp_types::state::Turn;
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{BUILD_SERVERS, BackgroundEnd, BackgroundKind, BuildServers, NoteExtra},
    versions::Decision,
};
use sepulkit_supervisor::{state::Version, version::program};
use sepulkit_tests::{
    FLAVOUR, FORGET, Flavour, LINGER, PATIENCE, PROBATION, PROOF, REAL_TOOLS, SHORT_LIMIT,
    script::{Step, call, prompt, say},
};
use serde_json::json;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    cli::{fine, new_session},
    extensions::notes,
    notices::read,
    rig::{
        CLI, Follower, LAUNCHER, PROBE, Rig, SUPERVISOR, Talk, eventually, is_complete, text,
        wait_until,
    },
};

/// Starts Sepulkit the way a user of the command line does. The client that's returned never starts
/// anything.
async fn start(rig: &Rig) -> Follower {
    start_with(rig, &[]).await
}

async fn start_with(rig: &Rig, variables: &[(&str, &str)]) -> Follower {
    rig.start_with(variables);
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    client
}

/// No version counts before its flaw shows, however slow the computer is.
const WATCHED: [(&str, &str); 1] = [(PROBATION, "120000")];

fn run(id: &str) -> Step {
    call("run", json!({ "id": id }))
}

/// What the agent has heard about versions in this turn.
fn heard(turn: &Turn) -> Vec<String> {
    let notes = notes(turn, &NoteExtra::Other).into_iter();
    notes.filter(|note| note.contains("version")).collect()
}

/// An agent improves Sepulkit: it runs a command that asks for the new version, and has more to do
/// after that.
async fn improve(rig: &Rig, client: &mut Follower, talk: &Talk, version: &str) -> (Uuid, Turn) {
    let build = format!("build-{version}");
    rig.hold(&build);
    let steps = [run(&build), run(&format!("look-{version}")), say("Done.")];
    let title = format!("Bring in {version}");
    client
        .prompt(talk, version, &prompt(&title, &steps))
        .await
        .unwrap();
    rig.command(&build).await;
    let id = client.want(version, Some(talk)).await;
    rig.release(&build);
    (id, client.end_of(talk, version).await)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_goes_on_in_the_version_that_it_has_brought_in() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    client.settles("first").await;
    let talk = client.new_session(&rig).await;
    rig.add_version("second", Flavour::Good);
    let first = client.host().identity.process;

    let (id, turn) = improve(&rig, &mut client, &talk, "second").await;
    assert!(is_complete(&turn), "{turn:?}");
    assert_eq!(text(&turn), "Done.");
    // Only this also says which version runs now.
    let end = client.end(id).await;
    assert_eq!(client.version(), "second");
    assert_ne!(client.host().identity.process, first);
    let heard = heard(&turn);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].contains("changed to the version second"));
    // Everything has run once, and the next step only in the new version.
    let ledger = rig.ledger();
    assert_eq!(ledger["build-second"], (1, 1));
    assert_eq!(ledger["look-second"], (1, 1));

    assert_eq!((&*end.from, &*end.to), ("first", "second"));
    assert_eq!(end.problem, None);
    client.settles("second").await;
    let about = client.host().running.as_ref().unwrap().about.clone();
    assert_eq!(about.as_deref(), Some("What's new in second"));
    assert_eq!(client.host().change, None);

    // Later turns are nothing special, and nobody says it again.
    let turn = client.ask(&talk, "And now?").await;
    assert!(is_complete(&turn) && notes(&turn, &NoteExtra::Other).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn whatever_is_wrong_with_a_version_the_last_one_goes_on() {
    let flaws = [
        (Flavour::FailsItsCheck, "doesn't like this computer"),
        (Flavour::CrashesAtTheStart, "crashed"),
        (Flavour::CantTalkToModels, "Nobody understands this request"),
        (Flavour::CrashesLater, "crashed"),
    ];
    let rig = Rig::supervised();
    let mut client = start_with(&rig, &WATCHED).await;
    // The same agent tries it again and again.
    let talk = client.new_session(&rig).await;
    for (number, (flavour, reason)) in flaws.into_iter().enumerate() {
        let name = format!("bad-{number}");
        rig.add_version(&name, flavour);
        let (id, turn) = improve(&rig, &mut client, &talk, &name).await;
        client
            .until("the way back", |it| {
                let host = it.mirror.host.as_ref()?;
                let last = host.last_change.as_ref()?;
                let is_back = host.running.as_ref()?.name == "first";
                (is_back && last.id == id && last.problem.is_some()).then_some(())
            })
            .await;
        let end = client.host().last_change.clone().unwrap();
        let problem = end.problem.unwrap();
        assert!(problem.contains(reason), "{flavour:?}: {problem}");

        // The agent doesn't have to do anything again, and gets to know why it's back.
        assert!(is_complete(&turn), "{flavour:?}: {turn:?}");
        assert_eq!(text(&turn), "Done.", "{flavour:?}");
        // If it crashes later, that can also be in the middle of the second command. Then nobody runs it again, and the
        // agent hears of it.
        let is_unknown = flavour == Flavour::CrashesLater
            && json!(turn).to_string().contains("Outcome unknown: ");
        for (command, is_unknown) in [("build", false), ("look", is_unknown)] {
            let ledger = rig.ledger();
            let (begun, ended) = ledger
                .get(&format!("{command}-{name}"))
                .copied()
                .unwrap_or_default();
            let has_run = (begun, ended) == (1, 1) || is_unknown && begun <= 1;
            assert!(has_run, "{flavour:?}: {command}: {begun}, {ended}");
        }
        client.settles("first").await;
        // If the flaw only shows later, that can be after the turn. Then it's in the next one.
        let next = client.ask(&talk, "Go on.").await;
        let heard = [heard(&turn), heard(&next)].concat();
        let reasons = heard.iter().filter(|note| note.contains(reason));
        assert_eq!(reasons.count(), 1, "{flavour:?}: {heard:?}");
    }
}

/// Three others keep working the whole time.
#[tokio::test(flavor = "multi_thread")]
async fn ten_changes_in_a_row_disturb_nobody() {
    const COMMANDS: usize = 40;
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let mut busy = Vec::new();
    for worker in 0..3 {
        let talk = client.new_session(&rig).await;
        let id = |step: usize| format!("worker-{worker}-{step}");
        let steps = (0..COMMANDS).map(|step| Step {
            say: format!("Step {step}."),
            pieces: 5,
            pause: 5,
            ..call("run", json!({ "id": id(step), "ms": 100 }))
        });
        let mut steps: Vec<_> = steps.collect();
        steps.push(say("All done."));
        let title = format!("Worker {worker}");
        client
            .prompt(&talk, &title, &prompt(&title, &steps))
            .await
            .unwrap();
        busy.push((talk, title));
    }
    let talk = client.new_session(&rig).await;
    for number in 0..10 {
        let name = format!("v{number}");
        rig.add_version(&name, Flavour::Good);
        let (id, turn) = improve(&rig, &mut client, &talk, &name).await;
        assert!(is_complete(&turn), "{turn:?}");
        assert_eq!(client.end(id).await.problem, None);
        assert_eq!(client.version(), name);
        assert_eq!(heard(&turn).len(), 1);
        assert_eq!(rig.ledger()[&format!("look-{name}")], (1, 1));
    }
    client.settles("v9").await;
    for (talk, title) in busy {
        let turn = client.end_of(&talk, &title).await;
        assert!(is_complete(&turn), "{turn:?}");
        assert!(text(&turn).ends_with("All done."));
        assert!(heard(&turn).is_empty(), "it's none of their business");
    }
    let ledger = rig.ledger();
    let workers = ledger.iter().filter(|(id, _)| id.starts_with("worker-"));
    assert_eq!(workers.clone().count(), 3 * COMMANDS);
    for (id, ran) in workers {
        assert_eq!(*ran, (1, 1), "{id}");
    }
    // Nobody needs all of them. The last ones stay, to go back to.
    eventually("the old versions are gone", || async {
        (rig.state().before.len() == 2).then_some(())
    })
    .await;
}

/// `sepulkit-test-host` gives commands a second, and then asks.
pub async fn start_with_a_long_command(rig: &Rig) -> (Follower, Talk) {
    let variables = [(PATIENCE, "1000")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(rig).await;
    rig.hold("long");
    let steps = [run("long"), run("after"), say("Fine.")];
    let long = prompt("A long one", &steps);
    client.prompt(&talk, "long", &long).await.unwrap();
    rig.command("long").await;
    (client, talk)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_decides_about_commands_that_take_long() {
    for decision in [Decision::Wait, Decision::Interrupt, Decision::CallOff] {
        let rig = Rig::supervised();
        rig.add_version("second", Flavour::Good);
        let (mut client, talk) = start_with_a_long_command(&rig).await;
        let id = client.want("second", None).await;
        let asked = client.is_asked().await;
        assert_eq!(asked.commands.len(), 1);
        assert_eq!(asked.commands[0].title, "Run long");
        assert_eq!(asked.commands[0].session, talk.session);
        client.decide(id, decision).await;
        match decision {
            Decision::Wait => {
                tokio::time::sleep(Duration::from_millis(1_500)).await;
                assert_eq!(client.version(), "first", "it really waits");
                rig.release("long");
            }
            Decision::Interrupt => {}
            Decision::CallOff => {
                client.end(id).await;
                rig.release("long");
            }
        }
        let turn = client.end_of(&talk, "long").await;
        assert!(is_complete(&turn), "{decision:?}: {turn:?}");
        assert_eq!(text(&turn), "Fine.");
        let end = client.end(id).await;
        let is_called_off = decision == Decision::CallOff;
        assert_eq!(end.problem.is_some(), is_called_off, "{decision:?}");
        let version = if is_called_off { "first" } else { "second" };
        assert_eq!(client.version(), version, "{decision:?}");
        let is_interrupted = decision == Decision::Interrupt;
        let long = if is_interrupted { (1, 0) } else { (1, 1) };
        assert_eq!(rig.ledger()["long"], long, "{decision:?}");
        assert_eq!(rig.ledger()["after"], (1, 1), "{decision:?}");
    }
}

/// Neither a server nor a long job has to stop for that, and nobody is asked. The same goes for a
/// command that the agent is still waiting for. And whoever waits for its end goes on waiting.
#[tokio::test(flavor = "multi_thread")]
async fn commands_go_on_in_the_next_version() {
    const LINES: usize = 600;
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    for id in ["server", "film", "tests"] {
        rig.hold(id);
    }
    let shell = |arguments| call("run", arguments);
    let film = json!({ "id": "film", "background": "task", "ms": 12_000, "lines": LINES });
    let steps = [
        shell(json!({ "id": "server", "background": "server" })),
        shell(film),
        shell(json!({ "id": "tests", "shell": true })),
        say("They all run."),
        say("The tests have passed."),
        say("The film is ready."),
    ];
    let all = prompt("Do three things", &steps);
    client.prompt(&talk, "all", &all).await.unwrap();
    rig.command("tests").await;
    let id_of =
        |it: &Follower, at: usize| it.extra(&talk).background.get(at).map(|it| it.id.clone());
    let film = client.until("the film", |it| id_of(it, 1)).await;
    let mut waits = rig.sepulkit(&["running", "--wait", &film[28..]]);
    let mut waits = waits.stdout(Stdio::piped()).spawn().unwrap();
    // The last one goes back in a hurry.
    for name in ["second", "third", "back"] {
        let begun = Instant::now();
        if name == "back" {
            client.settles("third").await;
            let back = rig
                .sepulkit(&["versions", "back", "--now"])
                .output()
                .unwrap();
            assert!(
                words(&back).contains("the version second again"),
                "{back:?}"
            );
            client.settles("second").await;
        } else {
            rig.add_version(name, Flavour::Good);
            let id = client.want(name, None).await;
            assert_eq!(client.end(id).await.problem, None);
            assert_eq!(client.version(), name);
        }
        // Whoever is asked gets a minute for that.
        assert!(
            begun.elapsed() < Duration::from_secs(50),
            "{:?}",
            begun.elapsed()
        );
        for id in ["server", "film", "tests"] {
            assert_eq!(rig.ledger()[id], (1, 0), "{id} in {name}");
        }
        assert_eq!(waits.try_wait().unwrap(), None, "the film goes on");
    }
    let turn = client.end_of(&talk, "all").await;
    assert_eq!(text(&turn), "They all run.");
    let result = json!(turn).to_string();
    assert!(result.contains("It goes on in the background."), "{result}");
    let running = client.extra(&talk).background;
    let kinds: Vec<_> = running.iter().map(|it| (it.kind, it.awaited)).collect();
    let (server, task) = (BackgroundKind::Server, BackgroundKind::Task);
    assert_eq!(kinds, [(server, false), (task, true), (task, true)]);

    let turn = |number: usize| {
        let talk = talk.clone();
        move |it: &Follower| it.chat(&talk).turns.get(number).cloned()
    };
    rig.release("tests");
    let tests = client.until("the end of the tests", turn(1)).await;
    assert_eq!(text(&tests), "The tests have passed.");
    let said = &tests.message.text;
    assert!(
        said.contains(" with exit code 0: ") && said.contains("\ntests is done\n"),
        "{said}"
    );
    rig.release("film");
    let film = client.until("the end of the film", turn(2)).await;
    assert_eq!(text(&film), "The film is ready.");
    // Whoever has waited reads the same as the agent, unless that was faster.
    let (waited, said) = (waits.wait_with_output().unwrap(), &film.message.text);
    let waited = words(&waited);
    assert!(
        waited.trim_end() == said || waited.starts_with("It has ended"),
        "{waited}"
    );
    let file = said.rsplit_once("Its output: ").unwrap().1;
    let output = fs::read_to_string(file).unwrap();
    let lines = (0..LINES).map(|line| format!("line {line} of film"));
    let expected: Vec<String> = lines.chain(["film is done".into()]).collect();
    assert_eq!(output.lines().collect::<Vec<_>>(), expected);

    let id = client.extra(&talk).background[0].id.clone();
    let stop = rig
        .sepulkit(&["running", "--stop", &id[28..]])
        .output()
        .unwrap();
    assert!(words(&stop).starts_with("Stopped: "), "{stop:?}");
    let ledger = rig.ledger();
    assert_eq!(
        [ledger["server"], ledger["film"], ledger["tests"]],
        [(1, 0), (1, 1), (1, 1)]
    );
}

/// Some servers start helpers that are as independent of them as a process can be. These go along, too:
/// whoever is gone couldn't write down its end any more.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_command_has_started_goes_on_with_it() {
    let rig = Rig::supervised();
    let variables = [(REAL_TOOLS, "1")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;

    let ledger = rig.place.folder.join("ledger.txt");
    let ledger = ledger.display();
    let run = |id: &str| format!("'{PROBE}' {id} 0 0 '{ledger}'");
    let mut helpers = vec!["child", "detached"];
    let mut lines = if cfg!(windows) {
        let start = |id: &str| {
            format!(
                "Start-Process -WindowStyle Hidden '{PROBE}' -ArgumentList '{id}', 0, 0, '\"{ledger}\"'"
            )
        };
        let from_another = start("detached").replace('\'', "''");
        vec![
            start("child"),
            format!("pwsh -NoProfile -Command '{from_another}'"),
        ]
    } else {
        vec![
            format!("{} &", run("child")),
            format!("nohup {} >/dev/null 2>&1 & disown", run("detached")),
        ]
    };
    if cfg!(target_os = "linux") {
        helpers.push("own-session");
        lines.push(format!("setsid -f {}", run("own-session")));
    }
    let call_it = if cfg!(windows) { "& " } else { "" };
    lines.push(format!("{call_it}{}", run("main")));
    let all: Vec<&str> = helpers.iter().copied().chain(["main"]).collect();
    all.iter().for_each(|id| rig.hold(id));
    let server = json!({ "command": lines.join("\n"), "background": "server" });
    let steps = [call("shell", server), say("It runs.")];
    let steps = prompt("Start it", &steps);
    client.prompt(&talk, "start", &steps).await.unwrap();
    let question = client.question(&talk).await;
    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "start").await;
    for id in &all {
        rig.command(id).await;
    }

    for name in ["second", "third", "fourth"] {
        rig.add_version(name, Flavour::Good);
        let id = client.want(name, None).await;
        assert_eq!(client.end(id).await.problem, None);
        client.settles(name).await;
    }
    helpers.iter().for_each(|id| rig.release(id));
    wait_until("the ends of the helpers", || {
        let ledger = rig.ledger();
        helpers.iter().all(|id| ledger[*id] == (1, 1))
    });
    assert_eq!(rig.ledger()["main"], (1, 0));
}

/// Otherwise, each change would make the next builds slow, and those that are just running would fail.
#[tokio::test(flavor = "multi_thread")]
async fn build_servers_go_on_in_the_next_version() {
    let rig = Rig::supervised();
    let variables = [(REAL_TOOLS, "1")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    let build = json!({ "command": rig.start_build_server("server") });
    let steps = prompt("Build it", &[call("shell", build), say("It's built.")]);
    client.prompt(&talk, "build", &steps).await.unwrap();
    let question = client.question(&talk).await;
    client.answer(&talk, &question, true, None).await.unwrap();
    client.end_of(&talk, "build").await;
    rig.command("server").await;

    let ask = json!({ "channel": talk.session });
    let found = client.client.request::<BuildServers>(BUILD_SERVERS, &ask);
    let before = found.await.unwrap();
    assert_eq!(before.servers.len(), 1);
    assert_eq!(before.servers[0].name, "VBCSCompiler");
    for name in ["second", "third"] {
        rig.add_version(name, Flavour::Good);
        let id = client.want(name, None).await;
        assert_eq!(client.end(id).await.problem, None);
        client.settles(name).await;
        let found = client.client.request::<BuildServers>(BUILD_SERVERS, &ask);
        assert_eq!(found.await.unwrap(), before, "the same one is still there");
    }
}

/// The disk is busy, or a backup has the file of the session for a moment. What has run in there for hours
/// doesn't wait for that. A call that's still waiting for its command does, and there's time for it.
#[tokio::test(flavor = "multi_thread")]
async fn commands_go_on_although_it_takes_long_to_save_that() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    for id in ["film", "tests"] {
        rig.hold(id);
    }
    let steps = [
        call("run", json!({ "id": "film", "background": "task" })),
        call("run", json!({ "id": "tests", "shell": true })),
        say("They run."),
        say("Both have ended."),
    ];
    let both = prompt("Do both", &steps);
    client.prompt(&talk, "both", &both).await.unwrap();
    rig.command("tests").await;
    let file = rig.lock_file_of(&talk);
    let id = client.want_at_once("second").await;
    wait_until("the film", || {
        rig.log().contains("a command goes on in this version")
    });
    tokio::time::sleep(Duration::from_secs(4)).await;
    drop(file);
    assert_eq!(client.end(id).await.problem, None);
    let turn = client.end_of(&talk, "both").await;
    assert_eq!(text(&turn), "They run.");
    assert_eq!(client.extra(&talk).background.len(), 2);
    let film_and_tests = || ["film", "tests"].map(|id| rig.ledger()[id]);
    assert_eq!(film_and_tests(), [(1, 0); 2]);
    for id in ["film", "tests"] {
        rig.release(id);
    }
    let are_through = |it: &Follower| it.extra(&talk).background.is_empty().then_some(());
    client.until("the end of both", are_through).await;
    assert_eq!(film_and_tests(), [(1, 1); 2]);
}

/// That can be before it, in the middle of it, when nobody looks after the command, and in the next version. As long
/// as it's at work, it goes on all the same, and its agent hears of its end once.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_can_reach_its_limit_while_the_version_changes() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let mut client = start_with(&rig, &[(SHORT_LIMIT, "1000")]).await;
    let mut all = Vec::new();
    for limit in [2, 4, 5, 6, 7, 8, 10] {
        let (talk, id) = (client.new_session(&rig).await, format!("build-{limit}"));
        rig.hold_aloud(&id);
        let build = json!({ "id": id, "shell": true, "timeout": limit });
        let steps = [call("run", build), say("It goes on."), say("It's built.")];
        let steps = prompt("Build it", &steps);
        client.prompt(&talk, "build", &steps).await.unwrap();
        all.push((talk, id));
    }
    for (_, id) in &all {
        rig.command(id).await;
    }
    // So it takes some seconds.
    let file = rig.lock_file_of(&all[6].0);
    let id = client.want_at_once("second").await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    drop(file);
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;
    // By then, the time of the last one is over, too.
    tokio::time::sleep(Duration::from_secs(8)).await;
    for (talk, id) in &all {
        let turn = client.end_of(talk, "build").await;
        assert_eq!(text(&turn), "It goes on.", "{id}");
        let [it] = &client.extra(talk).background[..] else {
            panic!("{id}: {:#?}", client.chat(talk).turns);
        };
        assert_eq!((it.awaited, it.ended), (true, None), "{id}");
        assert_eq!(rig.ledger()[id], (1, 0), "{id}");
    }
    for (talk, id) in &all {
        rig.release(id);
        let next = |it: &Follower| it.chat(talk).turns.get(1).cloned();
        let turn = client.until("what follows from its end", next).await;
        assert_eq!(text(&turn), "It's built.", "{id}");
        let said = &turn.message.text;
        assert_eq!(said.matches("This has ended after ").count(), 1, "{said}");
        assert_eq!(rig.ledger()[id], (1, 1), "{id}");
        assert_eq!(client.extra(talk).background, []);
    }
}

/// The owner of a server that nobody needs may change versions every day. If each host started to count
/// again, it would stay forever.
#[tokio::test(flavor = "multi_thread")]
async fn what_everybody_has_forgotten_ends_in_the_next_version_too() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let variables = [(FORGET, "24000")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    // Without a hold, because waiting for that takes some processor time.
    let server = json!({ "id": "server", "background": "server", "ms": 600_000 });
    let start_it = prompt("Start it", &[call("run", server), say("It runs.")]);
    client.ask(&talk, &start_it).await;
    // The first seconds don't count, because nobody knows yet how much it computes.
    let quiet = Instant::now();
    while quiet.elapsed() < Duration::from_secs(20) {
        let _ = timeout(Duration::from_millis(100), client.next()).await;
    }
    client.want("second", None).await;
    let is_there = |it: &Follower| (it.version() == "second").then_some(());
    client.until("the next version", is_there).await;
    let begun = Instant::now();
    let how_it_ended = |it: &Follower| it.extra(&talk).background[0].ended;
    let ended = client.until("its end", how_it_ended).await;
    assert_eq!(ended, BackgroundEnd::Forgotten);
    let left = begun.elapsed();
    assert!(left < Duration::from_secs(18), "{left:?}");
}

/// If the new version crashes, what it has taken over goes with it. Nothing starts again by itself, and
/// the agent hears of it.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_bad_version_has_taken_over_ends_with_it() {
    let flavours = [
        // This one never gets that far.
        (Flavour::FailsItsCheck, false),
        (Flavour::CrashesAtTheStart, true),
        (Flavour::CrashesLater, true),
    ];
    for (flavour, has_taken_it) in flavours {
        println!("{flavour:?}");
        let rig = Rig::supervised();
        let mut client = start_with(&rig, &WATCHED).await;
        let talk = client.new_session(&rig).await;
        rig.hold("film");
        let film = call("run", json!({ "id": "film", "background": "task" }));
        let steps = [film, say("It takes hours."), say("I see.")];
        client.ask(&talk, &prompt("Render it", &steps)).await;
        rig.command("film").await;

        rig.add_version("bad", flavour);
        let id = client.want("bad", None).await;
        assert!(client.end(id).await.problem.is_some());
        client.settles("first").await;
        if !has_taken_it {
            assert_eq!(client.extra(&talk).background.len(), 1);
            rig.release("film");
        }
        let turn = client.until("what follows from that", |it| {
            it.chat(&talk).turns.get(1).cloned()
        });
        let turn = turn.await;
        assert_eq!(text(&turn), "I see.");
        if has_taken_it {
            rig.release("film");
        }
        let (said, ran) = match has_taken_it {
            true => ("Outcome unknown: ", (1, 0)),
            false => (" with exit code 0: ", (1, 1)),
        };
        assert!(turn.message.text.contains(said), "{turn:?}");
        assert_eq!(rig.ledger()["film"], ran);
        assert_eq!(client.extra(&talk).background, []);
    }
}

/// That's a mistake which an agent makes easily, and it has nothing to do with what the others are doing.
/// So whatever runs goes back, and so does everybody's turn. If no agent has brought that version, the
/// user has to notice it.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_that_cant_talk_to_models_costs_the_others_nothing() {
    for by_hand in [false, true] {
        let rig = Rig::supervised();
        rig.add_version("bad", Flavour::CantTalkToModels);
        let mut client = start(&rig).await;
        let other = client.new_session(&rig).await;
        for id in ["film", "tests"] {
            rig.hold(id);
        }
        let steps = [
            call("run", json!({ "id": "film", "background": "task" })),
            call("run", json!({ "id": "tests", "shell": true })),
            say("They both run."),
            say("The tests have passed."),
            say("The film is ready."),
        ];
        let both = prompt("Do two things", &steps);
        client.prompt(&other, "both", &both).await.unwrap();
        rig.command("tests").await;

        if by_hand {
            // It has to show a window as well, so it stays on probation.
            client.has_window("first").await;
            client.want("bad", None).await;
            let is_in_trouble = |it: &Follower| {
                let activity = it.mirror.chats.get(&other.chat)?.activity.as_ref()?;
                activity.contains("Nobody understands").then_some(())
            };
            client.until("the trouble", is_in_trouble).await;
            let back = rig.sepulkit(&["versions", "back"]).output().unwrap();
            assert!(words(&back).contains("the version first again"), "{back:?}");
        } else {
            let talk = client.new_session(&rig).await;
            let (_, turn) = improve(&rig, &mut client, &talk, "bad").await;
            assert_eq!(text(&turn), "Done.");
            // It only goes on when it knows why the version is gone.
            let parts = json!(turn.response_parts).to_string();
            let at = |words: &str| parts.find(words).unwrap();
            assert!(at("Nobody understands") < at("look-bad"), "{parts}");
        }
        client.settles("first").await;
        let turn = client.end_of(&other, "both").await;
        assert!(is_complete(&turn), "{turn:?}");
        assert_eq!(text(&turn), "They both run.");
        let ends = [
            ("tests", "The tests have passed."),
            ("film", "The film is ready."),
        ];
        for (number, (id, said)) in (1..).zip(ends) {
            assert_eq!(rig.ledger()[id], (1, 0), "{id}");
            rig.release(id);
            let next = |it: &Follower| it.chat(&other).turns.get(number).cloned();
            let turn = client.until("what follows from that", next).await;
            assert_eq!(text(&turn), said);
            assert_eq!(rig.ledger()[id], (1, 1), "{id}");
        }
    }
}

/// Hours of work could be lost if the next version can't take them over, so somebody has to agree to
/// that.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_decides_about_what_goes_on_in_the_background() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::TakesNoCommands);
    let variables = [(PATIENCE, "1000")];
    let listed = rig.sepulkit(&["list"]).envs(variables).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    let talk = client.new_session(&rig).await;
    rig.hold("film");
    let film = call("run", json!({ "id": "film", "background": "task" }));
    let steps = [film, say("It takes hours."), say("I'll start it again.")];
    client.ask(&talk, &prompt("Render it", &steps)).await;
    rig.command("film").await;

    let id = client.want("second", None).await;
    let asked = client.is_asked().await;
    assert_eq!(asked.commands.len(), 1);
    assert_eq!(asked.commands[0].title, "Start film");
    assert_eq!(asked.commands[0].session, talk.session);
    client.decide(id, Decision::Interrupt).await;
    assert_eq!(client.end(id).await.problem, None);
    let turn = client.until("what follows from that", |it| {
        it.chat(&talk).turns.get(1).cloned()
    });
    let turn = turn.await;
    assert_eq!(text(&turn), "I'll start it again.");
    assert!(
        turn.message.text.contains("because Sepulkit had to end"),
        "{turn:?}"
    );
    assert_eq!(rig.ledger()["film"], (1, 0));
    assert_eq!(client.version(), "second");
    // The first host ends at once, so its answer can get lost. Then the app asks the second one.
    client.decide(id, Decision::Interrupt).await;
}

/// Whoever knows it already doesn't have to wait for the question.
#[tokio::test(flavor = "multi_thread")]
async fn the_user_can_decide_before_anyone_asks() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let (mut client, _) = start_with_a_long_command(&rig).await;
    let id = client.want("second", None).await;
    client.decide(id, Decision::Wait).await;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let _ = timeout(Duration::from_millis(100), client.next()).await;
        let change = client.host().change.as_ref();
        let waiting = change.and_then(|change| change.waiting.as_ref());
        assert!(waiting.is_none_or(|waiting| !waiting.asks));
        assert_eq!(client.version(), "first");
    }
    rig.release("long");
    assert_eq!(client.end(id).await.problem, None);
}

/// One command mustn't keep everybody else waiting all night.
#[tokio::test(flavor = "multi_thread")]
async fn without_an_answer_the_others_go_on() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let (mut client, _) = start_with_a_long_command(&rig).await;
    let other = client.new_session(&rig).await;
    let id = client.want("second", None).await;
    client.is_asked().await;
    let turn = client
        .ask(&other, &prompt("Another", &[run("other")]))
        .await;
    assert!(is_complete(&turn));
    assert_eq!(client.version(), "first");
    rig.release("long");
    assert_eq!(client.end(id).await.problem, None);
    assert_eq!(client.version(), "second");
}

#[tokio::test(flavor = "multi_thread")]
async fn users_go_back_by_hand() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    rig.add_version("second", Flavour::Good);
    improve(&rig, &mut client, &talk, "second").await;
    client.settles("second").await;
    let versions = |arguments: &[&str]| {
        let arguments = [&["versions"], arguments].concat();
        let output = rig.sepulkit(&arguments).output().unwrap();
        let output_text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{output:?}");
        output_text
    };
    let listed = versions(&[]);
    assert!(listed.starts_with("* second  What's new in second\n"));
    assert!(listed.contains("\n  first  What's new in first\n"));

    assert!(versions(&["back"]).contains("the version first again"));
    client.settles("first").await;
    let turn = client.ask(&talk, "Are you there?").await;
    assert!(is_complete(&turn));

    // It also works if nothing is running at all, for whatever reason.
    drop(client);
    let stopped = rig.sepulkit(&["stop-host"]).output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!rig.is_running());
    assert!(versions(&["back", "second"]).contains("the version second again"));
    let mut client = start(&rig).await;
    client.settles("second").await;
}

/// Nobody has a host from the end of the last one until the next one is there. So the last one doesn't tidy up, and what
/// sessions have saved is in the logs next to their files then. That's the same for everybody, also in an earlier version.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_notices_what_the_last_host_hasnt_tidied_up() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    // They're still open when it ends.
    let mut client = start_with(&rig, &[(LINGER, "600000")]).await;
    let sessions = [(); 4].map(|()| new_session(&rig));
    for session in &sessions {
        fine(&rig, &["prompt", session, "Are you there?"]);
        // The next host looks at all others, and then it also tidies up.
        read(&client, &Talk::named(session)).await;
    }
    let show = |session: &str| fine(&rig, &["show", session]);
    let before = sessions.each_ref().map(|session| show(session));
    let in_log = |session: &str| {
        let log = rig.place.folder.join(format!("sessions/{session}.db-wal"));
        fs::metadata(log).map_or(0, |log| log.len())
    };

    let id = client.want("second", None).await;
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;
    for session in &sessions {
        assert!(in_log(session) > 0, "{session} was tidied up");
    }
    let [archived, moved, deleted, idle] = &sessions;
    fine(&rig, &["archive", archived]);
    fine(
        &rig,
        &[
            "move",
            moved,
            rig.place.folder.parent().unwrap().to_str().unwrap(),
        ],
    );
    fine(&rig, &["delete", deleted]);
    assert_eq!(show(archived), before[0]);
    assert!(show(moved).starts_with(&before[1]), "{}", show(moved));
    let left = fs::read_dir(rig.place.folder.join("sessions")).unwrap();
    let mut left = left.map(|it| it.unwrap().file_name().into_string().unwrap());
    assert_eq!(left.find(|name| name.starts_with(&**deleted)), None);

    fine(&rig, &["versions", "back"]);
    client.settles("first").await;
    assert_eq!(show(idle), before[3]);
    drop(client);
    // Nobody waits for the next one.
    fine(&rig, &["stop-host"]);
    assert_eq!(in_log(idle), 0);
}

/// The hint says how to do that, so it has to work.
#[tokio::test(flavor = "multi_thread")]
async fn users_go_back_in_a_hurry() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let (mut client, talk) = start_with_a_long_command(&rig).await;
    rig.release("long");
    client.end_of(&talk, "long").await;
    let id = client.want("second", None).await;
    assert_eq!(client.end(id).await.problem, None);
    client.settles("second").await;

    rig.hold("longer");
    let longer = prompt("A longer one", &[run("longer"), say("Fine.")]);
    client.prompt(&talk, "longer", &longer).await.unwrap();
    rig.command("longer").await;
    let back = || {
        let mut back = rig.sepulkit(&["versions", "back"]);
        back.stdout(Stdio::piped()).stderr(Stdio::piped());
        back
    };
    let patient = back().spawn().unwrap();
    client.is_asked().await;
    let hasty = back().arg("--now").output().unwrap();
    for output in [hasty, patient.wait_with_output().unwrap()] {
        assert!(output.status.success(), "{}", words(&output));
        assert!(words(&output).contains("the version first again"));
    }
    client.settles("first").await;
    let turn = client.end_of(&talk, "longer").await;
    assert!(is_complete(&turn), "{turn:?}");
    assert_eq!(rig.ledger()["longer"], (1, 0));
}

/// Nobody knows yet whether the new version is any good. But it works, so what runs in it isn't
/// stopped just because the user wants the last one back.
#[tokio::test(flavor = "multi_thread")]
async fn users_can_go_back_early_and_lose_nothing() {
    let rig = Rig::supervised();
    rig.add_version("second", Flavour::Good);
    let variables = [(PATIENCE, "1000"), (PROOF, "300000")];
    let mut client = start_with(&rig, &variables).await;

    // This one moves there and back.
    let other = client.new_session(&rig).await;
    rig.hold("server");
    let server = call("run", json!({ "id": "server", "background": "server" }));
    let start_it = prompt("Start it", &[server, say("It runs.")]);
    client.ask(&other, &start_it).await;
    rig.command("server").await;

    // The agent that brings it in gets no whole answer there, so it stays on probation.
    let talk = client.new_session(&rig).await;
    rig.hold("build");
    rig.hold("answer");
    let answer = Step {
        held: Some("answer".into()),
        ..say("Done.")
    };
    let steps = prompt("Bring it in", &[run("build"), answer]);
    client.prompt(&talk, "bring", &steps).await.unwrap();
    rig.command("build").await;
    client.want("second", Some(&talk)).await;
    rig.release("build");
    client.runs("What's new in second").await;
    assert_eq!(rig.ledger()["server"], (1, 0));

    rig.hold("film");
    let film = prompt("Render it", &[run("film"), say("It's beautiful.")]);
    client.prompt(&other, "film", &film).await.unwrap();
    rig.command("film").await;
    assert!(client.host().running.as_ref().unwrap().is_on_probation);
    let mut back = rig.sepulkit(&["versions", "back"]);
    back.stdout(Stdio::piped()).stderr(Stdio::piped());
    let back = back.spawn().unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    rig.release("film");
    rig.release("answer");

    let output = back.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("the version first again"));
    client.settles("first").await;
    let turn = client.end_of(&other, "film").await;
    assert_eq!(text(&turn), "It's beautiful.");
    assert_eq!(rig.ledger()["film"], (1, 1));
    assert_eq!(rig.ledger()["server"], (1, 0));
    rig.release("server");
    let how_it_ended = |it: &Follower| it.extra(&other).background[0].ended;
    let ended = client.until("its end", how_it_ended).await;
    assert_eq!(ended, BackgroundEnd::Exited { code: Some(0) });
    // The agent hears that its version is out, and why.
    let turn = client.end_of(&talk, "bring").await;
    let next = client.ask(&talk, "What now?").await;
    let heard = [heard(&turn), heard(&next)].concat();
    let reasons = heard
        .iter()
        .filter(|it| it.contains("wanted the old version"));
    assert_eq!(reasons.count(), 1, "{heard:?}");
}

/// The user wants to stop everything, and nobody starts it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_host_stays_that_way() {
    let rig = Rig::supervised();
    let client = start(&rig).await;
    drop(client);
    let stopped = rig.sepulkit(&["stop-host"]).output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!rig.is_running());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!rig.is_running());
    // Until somebody needs it.
    start(&rig).await;
}

/// Code that's built like Sepulkit's, but in a moment: all programs are there already.
pub struct Code {
    folder: PathBuf,
    /// Where each file of a version comes from.
    files: BTreeMap<String, String>,
}

impl Code {
    /// In the folder `sepulkit` of the project.
    pub fn new(rig: &Rig) -> Self {
        Self::copy(rig, "sepulkit")
    }

    /// A copy of the code in another folder.
    fn copy(rig: &Rig, folder: &str) -> Self {
        let folder = rig.project().join(folder);
        fs::create_dir_all(folder.join("src")).unwrap();
        let manifest = r#"
            [package]
            name = "sepulkit-cli"
            version = "9.8.7"
            edition = "2024"
            [workspace]
            [workspace.metadata.sepulkit]
            build = ["run", "--quiet", "--package", "sepulkit-cli", "--"]
        "#;
        fs::write(folder.join("Cargo.toml"), manifest).unwrap();
        let program = r#"
            fn main() {
                let code = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
                println!("{}", std::env::var("TEST_FILES").unwrap().replace("CODE", &code));
            }
        "#;
        fs::write(folder.join("src/main.rs"), program).unwrap();
        fs::write(folder.join(".gitignore"), "target\nCargo.lock\n").unwrap();
        let programs = [
            (program::CLI, CLI),
            (program::HOST, rig.host_program),
            (program::SUPERVISOR, SUPERVISOR),
            ("sepulkit-test-probe", PROBE),
        ];
        let files = programs.map(|(name, path)| (program::file_name(name), path));
        let mut files: BTreeMap<String, String> =
            files.map(|(name, path)| (name, path.to_owned())).into();
        // So that each version is a new one. It comes from where the program was built.
        files.insert("news.txt".into(), "CODE/news.txt".into());
        files.insert(launcher(), LAUNCHER.into());
        let code = Self { folder, files };
        code.git(&["init", "--initial-branch=main"]);
        code
    }

    fn git(&self, arguments: &[&str]) -> String {
        let mut git = Command::new("git");
        git.args(["-c", "user.name=Test", "-c", "user.email=test@example.com"]);
        git.args(["-c", "commit.gpgsign=false"]).args(arguments);
        let output = git.current_dir(&self.folder).output().unwrap();
        assert!(output.status.success(), "{arguments:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    pub fn commit(&self, news: &str) -> String {
        fs::write(self.folder.join("news.txt"), news).unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "--message", news]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// `sepulkit handover` in the folder of the code.
    fn handover(&self, rig: &Rig, arguments: &[&str]) -> Command {
        self.set_up(rig.sepulkit(&[&["handover"], arguments].concat()))
    }

    /// The same for a `sepulkit` that was only built, and never installed.
    fn install(&self, rig: &Rig) -> Command {
        let mut sepulkit = rig.command_for(CLI);
        sepulkit.arg("handover");
        self.set_up(sepulkit)
    }

    fn set_up(&self, mut sepulkit: Command) -> Command {
        sepulkit.current_dir(self.folder.join("src"));
        sepulkit.envs(self.variables());
        sepulkit
    }

    /// What `sepulkit handover` needs to build it.
    pub fn variables(&self) -> [(&'static str, OsString); 2] {
        let files = json!({ "files": self.files }).to_string();
        let target = self.folder.join("target");
        [
            ("TEST_FILES", files.into()),
            ("CARGO_TARGET_DIR", target.into()),
        ]
    }
}

/// The one of `sepulkit`, in the folder of a version.
fn launcher() -> String {
    format!("bin/{}", program::file_name(program::CLI))
}

fn words(output: &Output) -> String {
    let all = [&*output.stdout, &*output.stderr].concat();
    String::from_utf8_lossy(&all).into_owned()
}

/// The whole way from the code to the next version, as an agent goes it.
#[tokio::test(flavor = "multi_thread")]
async fn sepulkit_handover_builds_the_next_version() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    let code = Code::new(&rig);
    let first = code.commit("A clock");

    rig.hold("build");
    let steps = [run("build"), run("look"), say("Done.")];
    let text = prompt("Improve Sepulkit", &steps);
    client.prompt(&talk, "improve", &text).await.unwrap();
    rig.command("build").await;
    let session = talk.session.strip_prefix("ahp-session:/").unwrap();
    let mut handover = code.handover(&rig, &[]);
    handover.env(AGENT_MARK, "1").env(SESSION_MARK, session);
    let output = handover.output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("just end this step"));
    assert_eq!(client.version(), "first", "it doesn't wait for the change");
    rig.release("build");
    let turn = client.end_of(&talk, "improve").await;
    assert!(is_complete(&turn), "{turn:?}");
    assert_eq!(heard(&turn).len(), 1);
    let running = client.runs("A clock").await;
    assert_eq!(running.commit.as_deref(), Some(&*first));
    assert_eq!(running.branch.as_deref(), Some("main"));
    assert!(!running.has_changes);
    client.settles(&running.name).await;

    // An agent can't decide for others.
    let mut now = code.handover(&rig, &["--now"]);
    let refused = now.env(AGENT_MARK, "1").output().unwrap();
    assert!(!refused.status.success());

    // People see how it goes. Without a commit, they have to say what's new.
    fs::write(code.folder.join("news.txt"), "A better clock").unwrap();
    let output = code
        .handover(&rig, &["--note", "A better clock"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("Sepulkit is the new version now"));
    let state = rig.state();
    let now = rig.versions().manifest(state.in_use().0.unwrap()).unwrap();
    assert_eq!(now.about.as_deref(), Some("A better clock"));
    let running = client.runs("A better clock").await;
    assert!(running.has_changes);

    // They also see if it doesn't go well.
    client.settles(&running.name).await;
    let mut bad = Code::copy(&rig, "sepulkit");
    let flavour = rig.project().join("flavour");
    fs::create_dir(&flavour).unwrap();
    Flavour::FailsItsCheck.write(&flavour).unwrap();
    let flavour = flavour.join(FLAVOUR).to_str().unwrap().to_owned();
    bad.files.insert(FLAVOUR.into(), flavour);
    let output = bad.handover(&rig, &["--note", "Bad"]).output().unwrap();
    assert!(!output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("doesn't like this computer"));
    assert_eq!(client.version(), running.name);

    // The same code again is the same version.
    let output = code.handover(&rig, &[]).output().unwrap();
    assert!(words(&output).contains("nothing has changed"), "{output:?}");

    // Code from before the clock would take it away again.
    client.settles(&running.name).await;
    code.git(&["stash"]);
    code.git(&["checkout", "--orphan", "other"]);
    code.commit("A calendar");
    let output = code.handover(&rig, &[]).output().unwrap();
    assert!(!output.status.success());
    assert!(words(&output).contains("Merge it first"), "{output:?}");
    let output = code.handover(&rig, &["--anyway"]).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));

    // If it can't be built, nothing happens, and the agent sees why.
    fs::write(code.folder.join("src/main.rs"), "fn main() { oops }").unwrap();
    let output = code.handover(&rig, &["--anyway"]).output().unwrap();
    assert!(!output.status.success());
    let words = words(&output);
    assert!(words.contains("can't be built"), "{words}");
    assert!(words.contains("cannot find value `oops`"), "{words}");
    fs::write(code.folder.join("Cargo.toml"), "<<<<<<< HEAD\n").unwrap();
    let output = code.handover(&rig, &["--anyway"]).output().unwrap();
    assert!(!output.status.success());
    let words = self::words(&output);
    assert!(words.contains("can't read the code"), "{words}");
    assert!(words.contains("<<<<<<< HEAD"), "{words}");
    let turn = client.ask(&talk, "Still there?").await;
    assert!(is_complete(&turn));
    client.runs("A calendar").await;
}

/// Somebody takes a change out again, and builds the same as before. That version is there already, but
/// it comes in like any other new one: the one that ran until then is the first to go back to. If an
/// agent goes back, it's the same as if the user does.
#[tokio::test(flavor = "multi_thread")]
async fn an_earlier_version_can_come_in_again_as_a_new_one() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    let code = Code::new(&rig);
    code.commit("A clock");
    code.commit("A calendar");
    let mut names = Vec::new();
    for commit in ["HEAD~1", "main", "main~1"] {
        code.git(&["checkout", "--quiet", commit]);
        let output = code.handover(&rig, &["--anyway"]).output().unwrap();
        assert!(output.status.success(), "{}", words(&output));
        let name = rig.state().in_use().0.unwrap().name.clone();
        client.settles(&name).await;
        names.push(name);
    }
    let [clock, calendar, again] = &names[..] else {
        panic!("{names:?}");
    };
    assert_eq!(again, clock);
    let before = || {
        let before = rig.state().before.into_iter();
        before.map(|version| version.name).collect::<Vec<_>>()
    };
    assert_eq!(before(), [calendar, "first"]);

    rig.hold("back");
    let steps = prompt("Go back", &[run("back"), say("Done.")]);
    client.prompt(&talk, "back", &steps).await.unwrap();
    rig.command("back").await;
    let session = talk.session.strip_prefix("ahp-session:/").unwrap();
    let mut back = rig.sepulkit(&["versions", "back"]);
    back.env(AGENT_MARK, "1").env(SESSION_MARK, session);
    let output = back.output().unwrap();
    let expected = format!("goes back to the version {calendar}");
    assert!(words(&output).contains(&expected), "{output:?}");
    rig.release("back");
    assert!(is_complete(&client.end_of(&talk, "back").await));
    client.settles(calendar).await;
    assert_eq!(before(), ["first", clock]);
}

/// An agent tries something in a folder of its own. Then it takes both variables out of its shell,
/// or only one of them, or leaves one of them behind. Whatever it does, the new version goes to the
/// Sepulkit that the agent runs in, or nowhere.
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_new_version_never_goes_into_another_folder() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    client.settles("first").await;
    let code = Code::new(&rig);
    // If this was wrong, it shouldn't be in the real folder of whoever runs this test.
    let usual = rig.project().join("usual");
    let other = rig.project().join("other");
    let handover = |change: &dyn Fn(&mut Command)| {
        let mut command = code.handover(&rig, &[]);
        command.env("LOCALAPPDATA", &usual);
        command.env("XDG_DATA_HOME", &usual);
        change(&mut command);
        command.output().unwrap()
    };

    code.commit("A clock");
    let output = handover(&|command| {
        command.env("SEPULKIT_FOLDER", &other);
    });
    assert!(!output.status.success());
    assert!(words(&output).contains("two different ones"), "{output:?}");
    assert!(!other.join("versions").exists());

    let output = handover(&|command| {
        command.env_remove("SEPULKIT_FOLDER");
    });
    assert!(output.status.success(), "{}", words(&output));
    client.runs("A clock").await;
    code.commit("A calendar");
    let output = handover(&|command| {
        command
            .env_remove("SEPULKIT_FOLDER")
            .env_remove("SEPULKIT_PIPE");
    });
    assert!(output.status.success(), "{}", words(&output));
    client.runs("A calendar").await;
    assert!(!usual.exists());
}

/// Two agents start from the same version. The one who comes second has to look at what the first one
/// has done, or it would be gone.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_takes_away_what_another_agent_brings_in() {
    let rig = Rig::supervised();
    let (mut client, _) = start_with_a_long_command(&rig).await;
    let one = Code::copy(&rig, "one");
    one.commit("The start of both");
    let other = Code::copy(&rig, "other");
    let from_one = |arguments: &[&str]| {
        let from = one.folder.to_str().unwrap();
        other.git(&["fetch", "--quiet", from, "main"]);
        other.git(arguments);
    };
    from_one(&["reset", "--quiet", "--hard", "FETCH_HEAD"]);
    one.commit("A clock");
    other.commit("A calendar");

    // It waits for the long command.
    let output = one.handover(&rig, &["--no-wait"]).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    let output = other.handover(&rig, &["--no-wait"]).output().unwrap();
    assert!(!output.status.success(), "{}", words(&output));
    let refused = words(&output);
    let is_told = refused.contains("Merge it first") && refused.contains("A clock");
    assert!(is_told, "{refused}");
    from_one(&["merge", "--strategy=ours", "FETCH_HEAD", "--message=Merge"]);
    other.commit("Both");
    let output = other.handover(&rig, &["--no-wait"]).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));

    rig.release("long");
    let running = client.runs("Both").await;
    client.settles(&running.name).await;
    let state = rig.state();
    let before = rig.versions().manifest(&state.before[0]).unwrap();
    assert_eq!(before.about.as_deref(), Some("A clock"));
}

/// Cargo mixes up what two copies of the same code build in the same folder.
#[tokio::test(flavor = "multi_thread")]
async fn copies_of_the_code_can_share_a_build_folder() {
    let rig = Rig::supervised();
    let mut client = start(&rig).await;
    let copies = ["one", "other"].map(|name| Code::copy(&rig, name));
    let shared = rig.project().join("shared");
    for (number, code) in [0, 1, 1, 0].map(|copy| &copies[copy]).iter().enumerate() {
        let news = format!("News {number} in {}", code.folder.display());
        code.commit(&news);
        let mut handover = code.handover(&rig, &["--anyway"]);
        let output = handover.env("CARGO_TARGET_DIR", &shared).output().unwrap();
        assert!(output.status.success(), "{}", words(&output));
        let running = client.runs(&news).await;
        let folder = rig.versions().folder(&Version::named(&*running.name));
        assert_eq!(fs::read_to_string(folder.join("news.txt")).unwrap(), news);
        client.settles(&running.name).await;
    }
}

/// Sepulkit doesn't always run when somebody brings in a version. Maybe it isn't even there yet, or it
/// doesn't start any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_also_comes_in_if_nothing_runs() {
    let rig = Rig::without_versions();
    let mut code = Code::new(&rig);
    // This path stays the same for ever.
    let sepulkit = |arguments: &[&str]| {
        let bin = rig.place.folder.join("bin");
        let mut sepulkit = rig.command_for(program::path(&bin, program::CLI));
        let output = sepulkit.args(arguments).output().unwrap();
        assert!(output.status.success(), "{arguments:?}: {}", words(&output));
        words(&output)
    };
    let about = |version: &Version| rig.versions().manifest(version).unwrap().about.unwrap();
    let counts = || about(&rig.state().current.unwrap());

    code.commit("The first one");
    let output = code.install(&rig).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert_eq!(counts(), "The first one");
    sepulkit(&["stop-host"]);
    assert!(!rig.is_running());
    let listed = sepulkit(&["versions"]);
    assert!(listed.contains("The first one"), "{listed}");
    assert!(!rig.is_running(), "it only looks");

    // The last one starts, and then it's a change like any other.
    code.commit("A clock");
    let output = code.install(&rig).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("Sepulkit is the new version now"));
    let mut client = rig.client().await;
    let running = client.runs("A clock").await;
    client.settles(&running.name).await;
    drop(client);
    assert_eq!(counts(), "A clock");
    let before: Vec<_> = rig.state().before.iter().map(about).collect();
    assert_eq!(before, ["The first one"]);

    // A virus scanner has taken something away, for example.
    sepulkit(&["stop-host"]);
    for version in rig.versions().all() {
        let version = Version::named(version.name);
        fs::remove_file(rig.versions().program(&version, program::HOST)).unwrap();
    }
    // Its launcher is no good, so the last one stays.
    code.files.insert(launcher(), PROBE.into());
    code.commit("Another clock");
    let output = code.install(&rig).output().unwrap();
    assert!(output.status.success(), "{}", words(&output));
    assert!(words(&output).contains("doesn't start any more"));
    assert_eq!(counts(), "Another clock");
    sepulkit(&["list"]);
    let mut client = start(&rig).await;
    let talk = client.new_session(&rig).await;
    assert!(is_complete(&client.ask(&talk, "Are you there?").await));
}
