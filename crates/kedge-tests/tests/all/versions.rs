//! Kedge changes to other versions of itself while agents work. Hosts, supervisors and `kedge` are
//! real programs, and a version can have a flaw that shows sooner or later.

use std::time::Duration;

use ahp_types::state::Turn;
use kedge_link::{
    extension::{HOST, HostState, NoteExtra},
    versions::{
        CHANGE_VERSION, ChangeEnd, ChangeVersion, DECIDE_CHANGE, DecideChange, Decision, Waiting,
    },
};
use kedge_tests::{
    Flavour, PATIENCE,
    script::{Step, call, prompt, say},
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    extensions::notes,
    rig::{Follower, Rig, Talk, eventually, is_complete, text},
};

/// Starts Kedge the way a user of the command line does. The client that's returned never starts
/// anything.
async fn start(rig: &Rig) -> Follower {
    let listed = rig.kedge(&["list"]).output().unwrap();
    assert!(listed.status.success(), "{listed:?}");
    let mut client = rig.client().await;
    client.until("the host", |it| it.mirror.host.clone()).await;
    client
}

fn run(id: &str) -> Step {
    call("run", json!({ "id": id }))
}

impl Follower {
    fn host(&self) -> &HostState {
        self.mirror.host.as_ref().unwrap()
    }

    /// The name of the version that runs.
    fn version(&self) -> String {
        self.host().running.as_ref().unwrap().name.clone()
    }

    /// Asks like `kedge handover` does in a command of an agent. Returns the ID of the change.
    pub async fn want(&self, version: &str, talk: Option<&Talk>) -> Uuid {
        let id = Uuid::now_v7();
        let params = ChangeVersion {
            channel: HOST.into(),
            id,
            version: version.into(),
            session: talk.map(|talk| talk.session.clone()),
            at_once: false,
        };
        let asked = self.client.request::<Value>(CHANGE_VERSION, params).await;
        asked.unwrap();
        id
    }

    async fn decide(&self, id: Uuid, decision: Decision) {
        let params = DecideChange {
            channel: HOST.into(),
            id,
            decision,
        };
        let done = self.client.request::<Value>(DECIDE_CHANGE, params).await;
        done.unwrap();
    }

    /// Waits until this version has passed its probation.
    pub async fn settles(&mut self, version: &str) {
        let what = format!("the version {version} to be trusted");
        self.until(&what, |it| {
            let running = it.mirror.host.as_ref()?.running.as_ref()?;
            (running.name == version && !running.is_on_probation).then_some(())
        })
        .await;
    }

    async fn end(&mut self, id: Uuid) -> ChangeEnd {
        self.until("the end of the change", |it| {
            let last = it.mirror.host.as_ref()?.last_change.clone()?;
            (last.id == id).then_some(last)
        })
        .await
    }

    /// Waits until the user is asked about running commands.
    async fn is_asked(&mut self) -> Waiting {
        self.until("the question about commands", |it| {
            let change = it.mirror.host.as_ref()?.change.as_ref()?;
            change.waiting.clone().filter(|waiting| waiting.asks)
        })
        .await
    }
}

/// What the agent has heard about versions in this turn.
fn heard(turn: &Turn) -> Vec<String> {
    let notes = notes(turn, &NoteExtra::Other).into_iter();
    notes.filter(|note| note.contains("version")).collect()
}

/// An agent improves Kedge: it runs a command that asks for the new version, and has more to do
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
    // If the new version can't talk to models, the turn fails there. Then the last version goes on
    // with it.
    let turn = client.until("the end of the work", |it| {
        let turns = it.mirror.chats.get(&talk.chat)?.turns.iter();
        let turn = turns.rev().find(|it| it.id == version)?;
        is_complete(turn).then(|| turn.clone())
    });
    (id, turn.await)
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
    assert_eq!(client.version(), "second");
    assert_ne!(client.host().identity.process, first);
    let heard = heard(&turn);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].contains("changed to the version second"));
    // Everything has run once, and the next step only in the new version.
    let ledger = rig.ledger();
    assert_eq!(ledger["build-second"], (1, 1));
    assert_eq!(ledger["look-second"], (1, 1));

    let end = client.end(id).await;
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
    let mut client = start(&rig).await;
    for (number, (flavour, reason)) in flaws.into_iter().enumerate() {
        let talk = client.new_session(&rig).await;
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
        for command in ["build", "look"] {
            let ran = rig.ledger()[&format!("{command}-{name}")];
            assert_eq!(ran, (1, 1), "{flavour:?}: {command}");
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
        let (_, turn) = improve(&rig, &mut client, &talk, &name).await;
        assert!(is_complete(&turn), "{turn:?}");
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

/// `kedge-test-host` gives commands a second, and then asks.
async fn start_with_a_long_command(rig: &Rig) -> (Follower, Talk) {
    let variables = [(PATIENCE, "1000")];
    let listed = rig.kedge(&["list"]).envs(variables).output().unwrap();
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
        let output = rig.kedge(&arguments).output().unwrap();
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
    let stopped = rig.kedge(&["stop-host"]).output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!rig.is_running());
    assert!(versions(&["back", "second"]).contains("the version second again"));
    let mut client = start(&rig).await;
    client.settles("second").await;
}

/// The user wants to stop everything, and nobody starts it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_host_stays_that_way() {
    let rig = Rig::supervised();
    let client = start(&rig).await;
    drop(client);
    let stopped = rig.kedge(&["stop-host"]).output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert!(!rig.is_running());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!rig.is_running());
    // Until somebody needs it.
    start(&rig).await;
}
