//! Commands that go on although their calls have returned: tasks whose end the agent waits for, and
//! servers that stay until somebody stops them.

use std::time::Duration;

use ahp_types::{
    actions::{SessionIsArchivedChangedAction, StateAction},
    state::{BackgroundWork, MessageKind, PendingMessageKind, ToolCallState},
};
use sepulkit_link::{
    AGENT_MARK, SESSION_MARK,
    extension::{
        self, BackgroundEnd, BackgroundKind, BackgroundOutput, InBackground, READ_BACKGROUND,
        SessionExtra,
    },
};
use sepulkit_tests::{
    FORGET, SILENCE,
    script::{Step, call, calls, prompt, say},
};
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::{
    cli::{end, fine, json, new_session, sepulkit, start, talk},
    rig::{Follower, Rig, Talk, calls as tool_calls, is_complete, text, wait_until},
};

fn run(id: &str, background: &str) -> Step {
    call("run", json!({ "id": id, "background": background }))
}

fn wait_for(rig: &Rig, id: &str) {
    wait_until(id, || rig.ledger().contains_key(id));
}

/// What the list says about this session.
fn listed(rig: &Rig, session: &str) -> SessionExtra {
    let list = json(rig, &["list"]);
    let list = list.as_array().unwrap().iter();
    let mut found = list.filter(|it| it["resource"].as_str().unwrap().ends_with(session));
    let meta = found.next().unwrap()["_meta"].as_object().cloned();
    extension::from_meta(meta.as_ref()).unwrap_or_default()
}

impl Follower {
    /// Waits until this is all that a session has in the background: what it is, how it has ended, and
    /// whether the agent goes on because of it.
    pub async fn background(
        &mut self,
        talk: &Talk,
        wanted: &[(BackgroundKind, Option<BackgroundEnd>, bool)],
    ) -> Vec<InBackground> {
        self.until(&format!("{wanted:?}"), |it| {
            let background = it.extra(talk).background;
            let short = background.iter().map(|it| (it.kind, it.ended, it.awaited));
            short.eq(wanted.iter().copied()).then_some(background)
        })
        .await
    }

    /// Waits for the turn with this number, and until it has ended.
    async fn turn(&mut self, talk: &Talk, number: usize) -> ahp_types::state::Turn {
        let what = format!("turn {number}");
        self.until(&what, |it| it.chat(talk).turns.get(number).cloned())
            .await
    }
}

const RUNS: Option<BackgroundEnd> = None;

/// The user has asked for something, and only gets the answer when it's there.
#[test]
fn an_agent_goes_on_when_its_task_has_ended() {
    let rig = Rig::new();
    let session = new_session(&rig);
    rig.hold("build");
    let steps = [run("build", "task"), say("It builds."), say("It's built.")];
    let asking = prompt("Build it", &steps);
    let asking = start(&mut rig.sepulkit(&["prompt", &session, &asking]));
    wait_for(&rig, "build");

    // It isn't at work, but it will be.
    wait_until("the end of the turn", || {
        fine(&rig, &["list"]).contains("  waits  ")
    });
    let list = fine(&rig, &["list"]);
    assert!(list.contains("1 in the background"), "{list}");
    let [it] = &listed(&rig, &session).background[..] else {
        panic!("only one is there");
    };
    assert_eq!(
        (it.kind, it.awaited, it.ended),
        (BackgroundKind::Task, true, RUNS)
    );
    assert!(it.command.contains("'build' 0 0"), "{it:?}");
    let shown = json(&rig, &["show", &session]);
    assert_eq!(shown["turns"][0]["id"], json!(it.turn));
    let running = json(&rig, &["running"]);
    assert_eq!(
        (&running[0]["id"], &running[0]["session"]),
        (&json!(it.id), &json!(session))
    );
    let running = fine(&rig, &["running"]);
    let (short, file) = (
        &it.id[it.id.len() - 8..],
        running[..].split_once("Its output: ").unwrap().1,
    );
    assert!(
        running.starts_with(&format!("{short}  task    now         ")),
        "{running}"
    );
    assert!(running.contains("  (Build it)\n"), "{running}");
    assert!(std::path::Path::new(file.trim_end()).exists(), "{running}");

    rig.release("build");
    let done = end(asking);
    let said = "The agent goes on when this has ended: ";
    assert_eq!(done.err.matches(said).count(), 1, "{done:?}");
    assert_eq!(
        (done.code, &*done.out),
        (0, "It builds.\n\nIt's built.\n\n"),
        "{done:?}"
    );
    assert_eq!(rig.ledger()["build"], (1, 1));
    let shown = json(&rig, &["show", &session, "--all"]);
    let turns = shown["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    let message = &turns[1]["message"];
    assert_eq!(message["origin"]["kind"], "systemNotification");
    let said = message["text"].as_str().unwrap();
    assert!(said.starts_with("This has ended after "), "{said}");
    assert!(said.lines().next().unwrap().contains(" with exit code 0: "));
    assert!(said.contains("\nbuild is done\nIts output: "), "{said}");
    assert_eq!(listed(&rig, &session).background, []);
    let nothing = sepulkit(&rig, &["running"]);
    assert_eq!(
        (nothing.code, &*nothing.err),
        (0, "Nothing goes on in the background.\n")
    );
}

/// Nobody waits for a server, and stopping the agent doesn't stop it.
#[test]
fn a_server_stays_until_the_user_stops_it() {
    let rig = Rig::new();
    let session = new_session(&rig);
    rig.hold("server");
    let steps = [run("server", "server"), say("It's there.")];
    let answer = fine(&rig, &["prompt", &session, &prompt("Start it", &steps)]);
    assert_eq!(answer, "It's there.\n\n");

    let endless = Step {
        hang: true,
        ..say("I think.")
    };
    let endless = prompt("Think", &[endless]);
    fine(&rig, &["prompt", &session, "--no-wait", &endless]);
    let stopped = sepulkit(&rig, &["stop", &session]);
    assert_eq!(stopped.code, 0, "{stopped:?}");
    assert!(
        stopped.err.starts_with("Still running in the background: "),
        "{stopped:?}"
    );
    let how = format!("`sepulkit running {session} --stop all` stops it.\n");
    assert!(stopped.err.ends_with(&how), "{stopped:?}");
    assert_eq!(rig.ledger()["server"], (1, 0));

    let running = json(&rig, &["running", &session]);
    let id = running[0]["id"].as_str().unwrap();
    let unknown = sepulkit(&rig, &["running", "--stop", "ffffff"]);
    assert_eq!(unknown.code, 1);
    assert!(
        unknown.err.contains("Nothing in the background has the ID"),
        "{unknown:?}"
    );
    let stop = fine(&rig, &["running", "--stop", &id[id.len() - 6..]]);
    assert!(stop.starts_with("Stopped: "), "{stop}");
    rig.release("server");
    assert_eq!(rig.ledger()["server"], (1, 0), "it was stopped");

    // The user has done it, so the agent only hears of it when they say something.
    assert_eq!(rig.requests().len(), 3);
    let last = Step {
        repeat_result: true,
        ..Step::default()
    };
    fine(&rig, &["prompt", &session, &prompt("And now?", &[last])]);
    let shown = json(&rig, &["show", &session]).to_string();
    assert!(shown.contains("The user has stopped it."), "{shown}");
    assert_eq!(listed(&rig, &session).background, []);
}

/// AHP has something for this, too.
#[tokio::test(flavor = "multi_thread")]
async fn other_clients_see_what_goes_on() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("a");
    let both = calls([
        (
            "run",
            json!({ "id": "a", "lines": 2, "background": "task" }),
        ),
        ("run", json!({ "id": "b", "background": "task" })),
    ]);
    let steps = [both, say("Two."), say("One."), say("None.")];
    client.ask(&talk, &prompt("Two at once", &steps)).await;
    let task = BackgroundKind::Task;
    // The second one has ended while the first turn was still running, or right after it.
    let [it] = &client.background(&talk, &[(task, RUNS, true)]).await[..] else {
        unreachable!("it's only one");
    };
    let work = client.until("AHP's list", |it| {
        let work = it.chat(&talk).background_work.clone()?;
        matches!(&work[..], [BackgroundWork::Shell(_)]).then_some(work)
    });
    let [BackgroundWork::Shell(work)] = &work.await[..] else {
        unreachable!("it was looked at");
    };
    assert_eq!((&work.id, &*work.label), (&it.id, "Start a"));
    assert_eq!((&work.started_at, &work.terminal), (&it.started_at, &None));
    assert!(work.command.contains("'a' 0 2"), "{work:?}");
    // Whoever comes later sees the same.
    let mut other = rig.client().await;
    other.open(&talk, None).await;
    assert_eq!(
        other.chat(&talk).background_work,
        client.chat(&talk).background_work
    );
    assert_eq!(
        other.extra(&talk).background,
        client.extra(&talk).background
    );

    let look = json!({ "channel": talk.chat, "id": it.id });
    let output: BackgroundOutput = client.client.request(READ_BACKGROUND, &look).await.unwrap();
    assert_eq!(output.text, "line 0 of a\nline 1 of a\n");
    rig.release("a");
    client.background(&talk, &[]).await;
    let is_empty = |it: &Follower| {
        it.chat(&talk)
            .background_work
            .as_ref()?
            .is_empty()
            .then_some(())
    };
    client.until("the end of AHP's list", is_empty).await;
    let look = client
        .client
        .request::<BackgroundOutput>(READ_BACKGROUND, &look);
    assert!(look.await.is_err(), "it isn't there any more");
}

/// Several ends at about the same time are one turn.
#[tokio::test(flavor = "multi_thread")]
async fn what_ends_together_is_said_together() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("a");
    rig.hold("b");
    let both = ["a", "b"].map(|id| ("run", json!({ "id": id, "background": "task" })));
    let steps = [calls(both), say("They run."), say("Both have ended.")];
    client.ask(&talk, &prompt("Two at once", &steps)).await;
    let task = BackgroundKind::Task;
    client
        .background(&talk, &[(task, RUNS, true), (task, RUNS, true)])
        .await;
    rig.command("a").await;
    rig.command("b").await;
    rig.release("a");
    rig.release("b");
    let turn = client.turn(&talk, 1).await;
    assert_eq!(text(&turn), "Both have ended.");
    let whole = json!(turn).to_string();
    for id in ["a", "b"] {
        assert!(whole.contains(&format!("{id} is done")), "{whole}");
    }
    sleep(Duration::from_secs(2)).await;
    assert_eq!(client.chat(&talk).turns.len(), 2);
}

/// "Send now" means now, also while a command runs. It goes on in the background.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_prompt_doesnt_wait_for_a_command() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("tests");
    let steps = [
        calls([
            ("run", json!({ "id": "tests", "shell": true })),
            ("write", json!({ "path": "a.txt", "content": "x" })),
        ]),
        say("Never."),
    ];
    client
        .prompt(&talk, "first", &prompt("Test it", &steps))
        .await
        .unwrap();
    rig.command("tests").await;
    let now = PendingMessageKind::Steering;
    let steps = [say("I listen."), say("They've passed.")];
    let text_of_it = prompt("Listen", &steps);
    client
        .pending(&talk, now, "second", &text_of_it)
        .await
        .unwrap();
    let first = client.end_of(&talk, "first").await;
    let results: Vec<&ToolCallState> = tool_calls(&first.response_parts).collect();
    let [ToolCallState::Completed(tests), ToolCallState::Cancelled(_)] = results[..] else {
        panic!("{results:?}");
    };
    let result = json!(tests).to_string();
    assert!(result.contains("It goes on in the background."), "{result}");
    assert!(!rig.project().join("a.txt").exists());
    let second = client.end_of(&talk, "second").await;
    assert_eq!(text(&second), "I listen.");
    client
        .background(&talk, &[(BackgroundKind::Task, RUNS, true)])
        .await;
    rig.release("tests");
    let third = client.turn(&talk, 2).await;
    assert_eq!(text(&third), "They've passed.");
    assert_eq!(rig.ledger()["tests"], (1, 1));
}

async fn archive(client: &Follower, talk: &Talk, is_archived: bool) {
    let archived = SessionIsArchivedChangedAction { is_archived };
    let archived = StateAction::SessionIsArchivedChanged(archived);
    let done = client.client.dispatch(&talk.session, &archived).await;
    done.unwrap();
}

/// They end together with their session, at the latest.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_on_in_a_session_that_was_put_away() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let steps = |id: &str| {
        let steps = [
            run(id, "server"),
            run(&format!("{id}-task"), "task"),
            say("Both run."),
        ];
        prompt("Start them", &steps)
    };
    for id in ["archived", "deleted"] {
        let talk = client.new_session(&rig).await;
        for command in [id.to_owned(), format!("{id}-task")] {
            rig.hold(&command);
        }
        client.ask(&talk, &steps(id)).await;
        rig.command(id).await;
        rig.command(&format!("{id}-task")).await;
        let (server, task) = (BackgroundKind::Server, BackgroundKind::Task);
        client
            .background(&talk, &[(server, RUNS, false), (task, RUNS, true)])
            .await;
        if id == "deleted" {
            let params = json!({ "channel": talk.session });
            let deleted = client.client.request::<Value>("disposeSession", params);
            deleted.await.unwrap();
        } else {
            archive(&client, &talk, true).await;
            client.background(&talk, &[]).await;
            sleep(Duration::from_secs(1)).await;
            assert_eq!(client.chat(&talk).turns.len(), 1, "it has woken up");
            archive(&client, &talk, false).await;
            let next = client.ask(&talk, "Are they still there?").await;
            let next = json!(next).to_string();
            assert!(
                next.contains("the user has archived this conversation"),
                "{next}"
            );
        }
        for command in [id.to_owned(), format!("{id}-task")] {
            rig.release(&command);
            assert_eq!(rig.ledger()[&command], (1, 0), "{command}");
        }
    }
}

/// Whether it ends in order or not: nothing goes on without a host, nothing starts again, and the agent
/// hears of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_hears_what_has_ended_with_its_host() {
    for dies in [false, true] {
        println!("the host dies: {dies}");
        let rig = Rig::with_host();
        let mut client = rig.client().await;
        let talk = client.new_session(&rig).await;
        rig.hold("server");
        rig.hold("task");
        let steps = [
            run("server", "server"),
            run("task", "task"),
            say("Both run."),
            say("Oh."),
        ];
        client.ask(&talk, &prompt("Start them", &steps)).await;
        let kinds = [
            (BackgroundKind::Server, RUNS, false),
            (BackgroundKind::Task, RUNS, true),
        ];
        client.background(&talk, &kinds).await;
        rig.command("server").await;
        rig.command("task").await;
        if dies {
            rig.kill_host();
        } else {
            let params = json!({ "channel": extension::HOST });
            let stopped = client.client.request::<Value>(extension::STOP_HOST, params);
            stopped.await.unwrap();
            assert_eq!(rig.wait_for_end(), Some(0));
        }
        rig.release("server");
        rig.release("task");
        rig.start_host();
        let turn = client.turn(&talk, 1).await;
        assert_eq!(text(&turn), "Oh.");
        assert_eq!(turn.message.origin.kind, MessageKind::SystemNotification);
        let whole = json!(turn).to_string();
        let said = match dies {
            false => "because Sepulkit had to end",
            true => "because Sepulkit stopped",
        };
        assert!(whole.contains(said), "{whole}");
        client.background(&talk, &[]).await;
        for id in ["server", "task"] {
            assert_eq!(rig.ledger()[id], (1, 0), "{id}");
        }
    }
}

/// Only the session is opened again then. Its command doesn't notice.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_survives_a_crash_of_its_session() {
    let rig = Rig::with_host();
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("task");
    let steps = [run("task", "task"), say("It runs."), say("It has ended.")];
    client.ask(&talk, &prompt("Start it", &steps)).await;
    client
        .background(&talk, &[(BackgroundKind::Task, RUNS, true)])
        .await;
    std::fs::write(rig.place.folder.join("crash"), "").unwrap();
    // This one finds nobody any more, and the next one does it.
    let next = prompt("Go on", &[say("Fine."), say("It has ended.")]);
    let next = client.ask(&talk, &next).await;
    assert!(is_complete(&next), "{next:?}");
    client
        .background(&talk, &[(BackgroundKind::Task, RUNS, true)])
        .await;
    rig.release("task");
    let turn = client.turn(&talk, 2).await;
    assert_eq!(text(&turn), "It has ended.");
    assert!(
        turn.message.text.contains(" with exit code 0: ")
            && turn.message.text.contains("\ntask is done\n"),
        "{turn:?}"
    );
    assert_eq!(rig.ledger()["task"], (1, 1));
}

/// Nobody has said anything for a day, and the command hasn't done anything either.
#[tokio::test(flavor = "multi_thread")]
async fn what_everybody_has_forgotten_is_stopped() {
    // On macOS, nobody can say how much a command computes.
    if cfg!(target_os = "macos") {
        return;
    }
    let rig = Rig::new();
    rig.start_host_with(&[(FORGET, "4800")]);
    let mut client = rig.client().await;
    let talk = client.new_session(&rig).await;
    rig.hold("server");
    let steps = [run("server", "server"), say("It runs.")];
    client.ask(&talk, &prompt("Start it", &steps)).await;
    let server = BackgroundKind::Server;
    client.background(&talk, &[(server, RUNS, false)]).await;
    let forgotten = Some(BackgroundEnd::Forgotten);
    client
        .background(&talk, &[(server, forgotten, false)])
        .await;
    rig.release("server");
    assert_eq!(rig.ledger()["server"], (1, 0));
    assert_eq!(client.chat(&talk).turns.len(), 1);
    let next = json!(client.ask(&talk, "Still there?").await).to_string();
    assert!(next.contains("hardly anything for a day"), "{next}");
}

/// Stands for a quarter of an hour. On a busy computer, a command needs some seconds until it prints
/// anything.
const LONG_SILENCE: Duration = Duration::from_millis(7_200);

/// If `sepulkit` came too early, it would start another host that doesn't know how long that is.
fn start_impatient_host(rig: &Rig) {
    let silence = LONG_SILENCE.as_millis().to_string();
    rig.start_host_with(&[(SILENCE, &silence)]);
    wait_until("the host", || rig.place.had_host());
}

/// The agent has taken a server for a task. It looks once whether that still works, and then the user
/// hears that the agent is done.
#[test]
fn nobody_waits_forever_for_a_task_that_does_nothing() {
    let rig = Rig::new();
    start_impatient_host(&rig);
    let session = new_session(&rig);
    rig.hold_aloud("server");
    let steps = [
        run("server", "task"),
        say("It runs."),
        say("It's fine."),
        say("It's gone."),
    ];
    let asking = prompt("Start it", &steps);
    let asking = start(&mut rig.sepulkit(&["prompt", &session, &asking]));
    wait_until("the end of the turn", || {
        fine(&rig, &["list"]).contains("  waits  ")
    });
    rig.hold("server");
    let done = end(asking);
    assert_eq!(
        (done.code, &*done.out),
        (0, "It runs.\n\nIt's fine.\n\n"),
        "{done:?}"
    );
    assert_eq!(rig.ledger()["server"], (1, 0), "it still runs");
    let [it] = &listed(&rig, &session).background[..] else {
        panic!("only one is there");
    };
    assert_eq!(
        (it.kind, it.awaited, it.silent, it.ended),
        (BackgroundKind::Task, false, true, RUNS)
    );
    let list = fine(&rig, &["list"]);
    assert!(
        !list.contains("waits") && list.contains("1 in the background"),
        "{list}"
    );
    // Once is enough.
    std::thread::sleep(LONG_SILENCE + Duration::from_secs(2));
    let shown = json(&rig, &["show", &session, "--all"]);
    let turns = shown["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2, "{shown}");
    let said = turns[1]["message"]["text"].as_str().unwrap();
    let first = said.lines().next().unwrap();
    assert!(first.starts_with("This has printed nothing for "), "{said}");
    let how = format!("sepulkit running --stop {}", &it.id[30..]);
    assert!(said.contains(&how), "{said}");

    rig.release("server");
    wait_until("the end of the server", || {
        let shown = json(&rig, &["show", &session, "--all"]);
        shown["turns"].as_array().unwrap().len() == 3
    });
    fine(&rig, &["wait", &session]);
    let shown = fine(&rig, &["show", &session]);
    assert!(shown.contains("It's gone."), "{shown}");
}

/// The agent waits in a call of its own for a task that hangs.
#[test]
fn an_agent_hears_that_its_task_hangs() {
    let rig = Rig::new();
    start_impatient_host(&rig);
    let session = new_session(&rig);
    rig.hold_aloud("tests");
    rig.hold("waiting");
    let steps = [
        run("tests", "task"),
        call("run", json!({ "id": "waiting" })),
        say("They hang."),
    ];
    let asking = start(&mut rig.sepulkit(&["prompt", &session, &prompt("Test it", &steps)]));
    wait_for(&rig, "waiting");
    let id = listed(&rig, &session).background[0].id.clone();
    let agent = |what: &str| {
        let mut command = rig.sepulkit(&["running", what, &id[30..]]);
        command.env(AGENT_MARK, "1").env(SESSION_MARK, &session);
        start(&mut command)
    };
    let waiting = agent("--wait");
    // By then, it knows that the task is still at work. Otherwise, it would have a reason to go on waiting.
    wait_until("the agent waits", || {
        rig.log_of(waiting.id()).contains(r#"method="subscribe""#)
    });
    rig.hold("tests");
    let waited = end(waiting);
    assert_eq!(waited.code, 0, "{waited:?}");
    assert!(
        waited.out.starts_with("It's still running, but "),
        "{waited:?}"
    );
    assert!(end(agent("--stop")).out.starts_with("Stopped: "));
    rig.release("waiting");
    let done = end(asking);
    assert_eq!((done.code, &*done.out), (0, "They hang.\n\n"), "{done:?}");
    let shown = json(&rig, &["show", &session, "--all"]);
    let turns = shown["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 1, "{shown}");
    let notes = shown.to_string();
    let notes = notes.matches("This has printed nothing for ").count();
    assert_eq!(notes, 1, "{shown}");
    assert_eq!(rig.ledger()["tests"], (1, 0));
    assert_eq!(listed(&rig, &session).background, []);
}

/// An agent uses the same commands, and hears nothing twice.
#[test]
fn an_agent_can_wait_for_its_task_and_stop_its_server() {
    let rig = Rig::new();
    let (session, other) = (new_session(&rig), new_session(&rig));
    for id in ["task", "server", "other"] {
        rig.hold(id);
    }
    let steps = [
        run("task", "task"),
        run("server", "server"),
        say("They run."),
        say("I see."),
    ];
    fine(
        &rig,
        &[
            "prompt",
            &session,
            "--no-wait",
            &prompt("Start them", &steps),
        ],
    );
    let steps = [run("other", "server"), say("It runs.")];
    fine(&rig, &["prompt", &other, &prompt("Another one", &steps)]);
    wait_until("both", || listed(&rig, &session).background.len() == 2);

    let agent = |arguments: &[&str]| {
        let mut command = rig.sepulkit(arguments);
        command.env(AGENT_MARK, "1").env(SESSION_MARK, &session);
        command
    };
    let id_of = |id: &str| {
        let background = listed(&rig, &session).background;
        let mut found = background
            .into_iter()
            .filter(|it| it.command.contains(&format!("'{id}'")));
        found.next().unwrap().id
    };
    let (task, server) = (id_of("task"), id_of("server"));
    let all = end(start(&mut agent(&["running"]))).out;
    assert_eq!(
        all.lines().filter(|it| it.contains("Its output: ")).count(),
        2,
        "{all}"
    );
    assert!(
        !all.contains("'other'") && !all.contains("(Start them)"),
        "{all}"
    );
    let stop = end(start(&mut agent(&["running", "--stop", &server[30..]])));
    assert!(stop.out.starts_with("Stopped: "), "{stop:?}");
    // It has done that itself, so nobody tells it.
    assert_eq!(listed(&rig, &session).background.len(), 1);
    let waiting = start(&mut agent(&["running", "--wait", &task[30..]]));
    rig.release("task");
    let waited = end(waiting);
    assert_eq!(waited.code, 0, "{waited:?}");
    assert!(waited.out.starts_with("It has ended"), "{waited:?}");
    fine(&rig, &["wait", &session]);
    let shown = json(&rig, &["show", &session, "--all"]);
    let turns = shown["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2, "{shown}");
    assert!(!turns[1].to_string().contains("'server'"), "{shown}");
    let ledger = rig.ledger();
    assert_eq!(
        [ledger["task"], ledger["server"], ledger["other"]],
        [(1, 1), (1, 0), (1, 0)]
    );
}

/// Somebody who stops the agent sees at once what goes on, and can stop that, too.
#[test]
fn a_talk_says_what_goes_on() {
    let rig = Rig::new();
    let session = new_session(&rig);
    rig.hold("server");
    let endless = Step {
        hang: true,
        ..Step::default()
    };
    let steps = prompt("Start it", &[run("server", "server"), endless]);
    fine(&rig, &["prompt", &session, "--no-wait", &steps]);
    wait_until("the server", || {
        listed(&rig, &session).background.len() == 1
    });
    let done = talk(
        &rig,
        &["open", &session],
        &[
            "/stop",
            "/wait",
            "/running",
            "/running stop all",
            "/running",
        ],
    );
    let said = format!("{}{}", done.out, done.err);
    assert_eq!(done.code, 5, "{said}");
    let parts = [
        "Still running in the background: ",
        "/running stop all stops it.",
        "Stopped.",
        "  server  now  ",
        "Stopped: ",
        "Nothing goes on in the background.",
    ];
    let mut rest = &said[..];
    for part in parts {
        let (_, after) = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("no \"{part}\" in {said}"));
        rest = after;
    }
    rig.release("server");
    assert_eq!(rig.ledger()["server"], (1, 0));
}
